//! FSRS-6 memory model and a compact Anki-style scheduler built on top of it.
//!
//! The memory formulas and default weights mirror the reference implementation in
//! `open-spaced-repetition/fsrs-rs` (`DEFAULT_PARAMETERS`, 21 weights, FSRS-6).
//! Learning/relearning steps sit around the memory model the same way they do in Anki:
//! short-term reviews update memory with `delta_t = 0`, and graduation turns the current
//! stability into a day interval for the deck's desired retention.

pub const W: [f32; 21] = [
    0.212, 1.2931, 2.3065, 8.2956, 6.4133, 0.8334, 3.0194, 0.001, 1.8722, 0.1666, 0.796, 1.4835,
    0.0614, 0.2629, 1.6483, 0.6014, 1.8729, 0.5425, 0.0912, 0.0658, 0.1542,
];
pub const S_MIN: f32 = 0.001;
pub const S_MAX: f32 = 36500.0;
pub const D_MIN: f32 = 1.0;
pub const D_MAX: f32 = 10.0;
/// `-w[20]`; the power forgetting curve exponent.
pub const DECAY: f32 = -W[20];
pub const MAX_INTERVAL_DAYS: i64 = 36500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i64)]
pub enum Rating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl Rating {
    pub fn from_i64(v: i64) -> Option<Self> {
        match v {
            1 => Some(Rating::Again),
            2 => Some(Rating::Hard),
            3 => Some(Rating::Good),
            4 => Some(Rating::Easy),
            _ => None,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn as_f32(self) -> f32 {
        self as i64 as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum CardState {
    New = 0,
    Learning = 1,
    Review = 2,
    Relearning = 3,
}

impl CardState {
    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => CardState::Learning,
            2 => CardState::Review,
            3 => CardState::Relearning,
            _ => CardState::New,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemoryState {
    pub stability: f32,
    pub difficulty: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchedCard {
    pub state: CardState,
    pub due: i64,
    pub stability: f32,
    pub difficulty: f32,
    pub reps: i64,
    pub lapses: i64,
    pub last_review: Option<i64>,
    pub elapsed_days: i64,
    pub scheduled_days: i64,
    pub step_index: i64,
}

impl SchedCard {
    #[cfg(test)]
    pub fn new(due: i64) -> Self {
        Self {
            state: CardState::New,
            due,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            elapsed_days: 0,
            scheduled_days: 0,
            step_index: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeckConfig {
    pub desired_retention: f32,
    /// Learning step delays in seconds (e.g. [60, 600]).
    pub learning_steps: Vec<i64>,
    /// Relearning step delays in seconds (e.g. [600]).
    pub relearning_steps: Vec<i64>,
}

impl Default for DeckConfig {
    fn default() -> Self {
        Self {
            desired_retention: 0.9,
            learning_steps: vec![60, 600],
            relearning_steps: vec![600],
        }
    }
}

fn clamp_s(s: f32) -> f32 {
    s.clamp(S_MIN, S_MAX)
}

fn factor() -> f32 {
    // exp(ln(0.9) / decay) - 1
    ((0.9f32.ln()) / DECAY).exp() - 1.0
}

/// Probability of recalling after `days_elapsed` given stability `s`.
pub fn retrievability(days_elapsed: f32, s: f32) -> f32 {
    let s = clamp_s(s);
    (days_elapsed / s * factor() + 1.0).powf(DECAY)
}

/// Continuous interval in days that yields the desired retention.
pub fn next_interval_days(stability: f32, desired_retention: f32) -> f32 {
    let s = clamp_s(stability);
    let r = desired_retention.clamp(0.5, 0.995);
    s / factor() * (r.powf(1.0 / DECAY) - 1.0)
}

pub fn init_stability(rating: Rating) -> f32 {
    W[(rating.as_i64() - 1) as usize]
}

/// Unclamped initial difficulty (used raw inside mean reversion, matching FSRS-6).
pub fn init_difficulty(rating: Rating) -> f32 {
    W[4] - (W[5] * (rating.as_f32() - 1.0)).exp() + 1.0
}

fn stability_after_success(last_s: f32, last_d: f32, r: f32, rating: Rating) -> f32 {
    let hard_penalty = if rating == Rating::Hard { W[15] } else { 1.0 };
    let easy_bonus = if rating == Rating::Easy { W[16] } else { 1.0 };
    last_s
        * (W[8].exp() * (-last_d + 11.0) * last_s.powf(-W[9])
            * (((-r + 1.0) * W[10]).exp() - 1.0)
            * hard_penalty
            * easy_bonus
            + 1.0)
}

fn stability_after_failure(last_s: f32, last_d: f32, r: f32) -> f32 {
    let new_s = W[11]
        * last_d.powf(-W[12])
        * ((last_s + 1.0).powf(W[13]) - 1.0)
        * (((-r + 1.0) * W[14]).exp());
    let min_s = last_s / (W[17] * W[18]).exp();
    new_s.max(min_s)
}

fn stability_short_term(last_s: f32, rating: Rating) -> f32 {
    let sinc = (W[17] * (rating.as_f32() - 3.0 + W[18])).exp() * last_s.powf(-W[19]);
    let sinc = if rating >= Rating::Good {
        sinc.max(1.0)
    } else {
        sinc
    };
    last_s * sinc
}

fn next_difficulty(difficulty: f32, rating: Rating) -> f32 {
    let delta_d = -W[6] * (rating.as_f32() - 3.0);
    difficulty + (10.0 - difficulty) * delta_d / 9.0
}

fn mean_reversion(difficulty: f32) -> f32 {
    W[7] * (init_difficulty(Rating::Easy) - difficulty) + difficulty
}

/// One FSRS-6 memory update. `prev == None` initialises a new card.
pub fn next_memory(prev: Option<MemoryState>, elapsed_days: u32, rating: Rating) -> MemoryState {
    let Some(prev) = prev else {
        return MemoryState {
            stability: init_stability(rating).clamp(S_MIN, S_MAX),
            difficulty: init_difficulty(rating).clamp(D_MIN, D_MAX),
        };
    };
    let last_s = clamp_s(prev.stability);
    let last_d = prev.difficulty.clamp(D_MIN, D_MAX);
    let r = retrievability(elapsed_days as f32, last_s);

    let new_s = if elapsed_days == 0 {
        stability_short_term(last_s, rating)
    } else if rating == Rating::Again {
        stability_after_failure(last_s, last_d, r)
    } else {
        stability_after_success(last_s, last_d, r, rating)
    };

    let new_d = mean_reversion(next_difficulty(last_d, rating)).clamp(D_MIN, D_MAX);

    MemoryState {
        stability: new_s.clamp(S_MIN, S_MAX),
        difficulty: new_d,
    }
}

fn hard_delay(steps: &[i64], index: usize) -> i64 {
    if index + 1 < steps.len() {
        ((steps[index] + steps[index + 1]) / 2).max(steps[index])
    } else {
        steps[index]
    }
}

fn step_or(steps: &[i64], fallback: i64) -> i64 {
    steps.first().copied().unwrap_or(fallback).max(1)
}

fn interval_for(stability: f32, desired_retention: f32) -> i64 {
    let raw = next_interval_days(stability, desired_retention);
    if !raw.is_finite() {
        return 1;
    }
    (raw.round() as i64).clamp(1, MAX_INTERVAL_DAYS)
}

fn graduate(card: &mut SchedCard, now: i64, cfg: &DeckConfig) {
    card.state = CardState::Review;
    card.step_index = 0;
    let days = interval_for(card.stability, cfg.desired_retention);
    card.scheduled_days = days;
    card.due = now.saturating_add(days * 86_400);
}

/// Apply a rating to a card and return the next scheduling state.
///
/// In learning/relearning, step delays come from the deck config; once graduated the
/// day interval is derived from the FSRS stability and desired retention.
pub fn schedule(card: &SchedCard, rating: Rating, now: i64, cfg: &DeckConfig) -> SchedCard {
    let mut c = card.clone();
    let elapsed_days = match c.last_review {
        Some(last) => ((now - last).max(0) / 86_400) as u32,
        None => 0,
    };
    let prev_memory = if c.state == CardState::New || c.stability <= 0.0 {
        None
    } else {
        Some(MemoryState {
            stability: c.stability,
            difficulty: c.difficulty,
        })
    };
    let memory = next_memory(prev_memory, elapsed_days, rating);
    c.stability = memory.stability;
    c.difficulty = memory.difficulty;
    c.reps += 1;
    c.elapsed_days = elapsed_days as i64;
    c.last_review = Some(now);

    let learn = &cfg.learning_steps;
    let relearn = &cfg.relearning_steps;
    let step0_learn = step_or(learn, 60);
    let step0_relearn = step_or(relearn, 600);

    match c.state {
        CardState::New => match rating {
            Rating::Again => {
                c.state = CardState::Learning;
                c.step_index = 0;
                c.due = now + step0_learn;
                c.scheduled_days = 0;
            }
            Rating::Hard => {
                c.state = CardState::Learning;
                c.step_index = 0;
                let steps = if learn.is_empty() { &[step0_learn][..] } else { &learn[..] };
                c.due = now + hard_delay(steps, 0);
                c.scheduled_days = 0;
            }
            Rating::Good => {
                if step0_learn > 0 && learn.len() > 1 {
                    c.state = CardState::Learning;
                    c.step_index = 1;
                    c.due = now + learn[1];
                    c.scheduled_days = 0;
                } else if learn.is_empty() {
                    graduate(&mut c, now, cfg);
                } else if learn.len() == 1 {
                    // Single learning step: Good graduates right away.
                    graduate(&mut c, now, cfg);
                } else {
                    c.state = CardState::Learning;
                    c.step_index = 1;
                    c.due = now + learn[1];
                    c.scheduled_days = 0;
                }
            }
            Rating::Easy => graduate(&mut c, now, cfg),
        },
        CardState::Learning => {
            let steps: Vec<i64> = if learn.is_empty() { vec![step0_learn] } else { learn.clone() };
            match rating {
                Rating::Again => {
                    c.step_index = 0;
                    c.due = now + steps[0];
                }
                Rating::Hard => {
                    let i = (c.step_index.max(0) as usize).min(steps.len() - 1);
                    c.step_index = i as i64;
                    c.due = now + hard_delay(&steps, i);
                }
                Rating::Good => {
                    let next_i = c.step_index.max(-1) + 1;
                    if next_i >= steps.len() as i64 {
                        graduate(&mut c, now, cfg);
                    } else {
                        let i = next_i as usize;
                        c.step_index = i as i64;
                        c.due = now + steps[i];
                    }
                }
                Rating::Easy => graduate(&mut c, now, cfg),
            }
        }
        CardState::Review => match rating {
            Rating::Again => {
                c.lapses += 1;
                // Relearning steps are capped at one day so the card comes back promptly.
                let first = relearn.first().copied().unwrap_or(step0_relearn).clamp(60, 86_400);
                c.state = CardState::Relearning;
                c.step_index = 0;
                c.scheduled_days = 0;
                c.due = now + first;
            }
            _ => graduate(&mut c, now, cfg),
        },
        CardState::Relearning => {
            let mut steps: Vec<i64> = if relearn.is_empty() {
                vec![step0_relearn]
            } else {
                relearn.iter().map(|s| (*s).clamp(60, 86_400)).collect()
            };
            if steps.is_empty() {
                steps.push(600);
            }
            match rating {
                Rating::Again => {
                    c.step_index = 0;
                    c.due = now + steps[0];
                }
                Rating::Hard => {
                    let i = (c.step_index.max(0) as usize).min(steps.len() - 1);
                    c.step_index = i as i64;
                    c.due = now + hard_delay(&steps, i);
                }
                Rating::Good => {
                    let next_i = c.step_index.max(-1) + 1;
                    if next_i >= steps.len() as i64 {
                        graduate(&mut c, now, cfg);
                    } else {
                        let i = next_i as usize;
                        c.step_index = i as i64;
                        c.due = now + steps[i];
                    }
                }
                Rating::Easy => graduate(&mut c, now, cfg),
            }
        }
    }
    c
}

/// Simpler public helper used for the four answer-button previews.
pub fn preview(card: &SchedCard, now: i64, cfg: &DeckConfig) -> [(Rating, SchedCard); 4] {
    [
        (Rating::Again, schedule(card, Rating::Again, now, cfg)),
        (Rating::Hard, schedule(card, Rating::Hard, now, cfg)),
        (Rating::Good, schedule(card, Rating::Good, now, cfg)),
        (Rating::Easy, schedule(card, Rating::Easy, now, cfg)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falling_retrievability_and_desired_interval() {
        let r = retrievability(3.0, 3.0);
        assert!((r - 0.9).abs() < 1e-4, "r = {r}");
        let days = next_interval_days(10.0, 0.9);
        assert!((days - 10.0).abs() < 1e-3, "days = {days}");
        // Wanting to remember less means you can wait longer before the next review.
        let lower_retention = next_interval_days(10.0, 0.8);
        assert!(lower_retention > days);
        let higher_retention = next_interval_days(10.0, 0.95);
        assert!(higher_retention < days);
    }

    #[test]
    fn matches_reference_fsrs6_memory_state() {
        // Mirrors `test_memory_state` from fsrs-rs: ratings / intervals pairs with retention 0.9.
        let ratings = [1u32, 3, 3, 3, 3, 3];
        let intervals = [0u32, 0, 1, 3, 8, 21];
        let mut memory: Option<MemoryState> = None;
        for (r, dt) in ratings.iter().zip(intervals.iter()) {
            memory = Some(next_memory(memory, *dt, Rating::from_i64(*r as i64).unwrap()));
        }
        let m = memory.unwrap();
        assert!((m.stability - 53.62691).abs() < 1e-3, "stability = {}", m.stability);
        assert!((m.difficulty - 6.3574867).abs() < 1e-3, "difficulty = {}", m.difficulty);
    }

    #[test]
    fn new_card_learning_flow() {
        let cfg = DeckConfig::default();
        let now = 1_000_000;
        let new = SchedCard::new(now);

        let again = schedule(&new, Rating::Again, now, &cfg);
        assert_eq!(again.state, CardState::Learning);
        assert_eq!(again.due, now + 60);
        assert_eq!(again.reps, 1);

        let good = schedule(&new, Rating::Good, now, &cfg);
        assert_eq!(good.state, CardState::Learning);
        assert_eq!(good.due, now + 600);
        assert_eq!(good.step_index, 1);

        // Good on the last learning step graduates using FSRS stability.
        let graded = schedule(&good, Rating::Good, now + 600, &cfg);
        assert_eq!(graded.state, CardState::Review);
        assert!(graded.scheduled_days >= 1, "scheduled = {}", graded.scheduled_days);
        assert_eq!(graded.due, now + 600 + graded.scheduled_days * 86_400);
        assert_eq!(graded.last_review, Some(now + 600));

        // Easy skips learning steps entirely.
        let easy = schedule(&new, Rating::Easy, now, &cfg);
        assert_eq!(easy.state, CardState::Review);
        assert!(easy.scheduled_days > good.scheduled_days.max(1));
    }

    #[test]
    fn review_again_lapses_and_easy_is_longest() {
        let cfg = DeckConfig::default();
        let now = 1_000_000;
        let review = schedule(&SchedCard::new(now), Rating::Easy, now, &cfg);        assert_eq!(review.state, CardState::Review);
        assert!(review.scheduled_days >= 1);

        let day = 86_400;
        let later = now + review.scheduled_days * day;
        let again = schedule(&review, Rating::Again, later, &cfg);
        assert_eq!(again.state, CardState::Relearning);
        assert_eq!(again.lapses, 1);
        assert_eq!(again.due, later + 600);

        let mut previews = preview(&review, later, &cfg);
        previews.sort_by_key(|(r, _)| *r);
        // Sorted order is Again, Hard, Good, Easy.
        let [_, hard, _, easy] = previews;
        assert_eq!(hard.0, Rating::Hard);
        assert_eq!(easy.0, Rating::Easy);
        assert!(easy.1.scheduled_days >= hard.1.scheduled_days);

        // Graduating from relearning goes back to review state.
        let relearned = schedule(&again, Rating::Good, later + 600, &cfg);
        assert_eq!(relearned.state, CardState::Review);
        assert!(relearned.scheduled_days >= 1);
    }

    #[test]
    fn same_day_reviews_use_short_term_memory() {
        let now = 1_000_000;
        let prev = MemoryState {
            stability: 3.0,
            difficulty: 5.0,
        };
        let good = next_memory(Some(prev), 0, Rating::Good);
        let hard = next_memory(Some(prev), 0, Rating::Hard);
        let again = next_memory(Some(prev), 0, Rating::Again);
        assert!(good.stability >= prev.stability);
        assert!(hard.stability < good.stability);
        assert!(again.stability < hard.stability);
        let _ = now;
    }
}
