//! Small, dependency-free localization layer (English + Brazilian Portuguese).

use axum::http::HeaderMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Pt,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pt => "pt",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        let c = code.trim().to_ascii_lowercase();
        if c.starts_with("pt") {
            Some(Lang::Pt)
        } else if c.starts_with("en") {
            Some(Lang::En)
        } else {
            None
        }
    }

    pub fn from_headers(headers: &HeaderMap) -> Lang {
        if let Some(cookie) = headers.get(axum::http::header::COOKIE).and_then(|v| v.to_str().ok()) {
            for part in cookie.split(';') {
                let part = part.trim();
                if let Some(value) = part.strip_prefix("lang=") {
                    if let Some(lang) = Lang::from_code(value) {
                        return lang;
                    }
                }
            }
        }
        if let Some(accept) = headers.get(axum::http::header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()) {
            // Prefer Portuguese only when it is explicitly preferred over English.
            let lower = accept.to_ascii_lowercase();
            let pt_pos = lower.find("pt");
            let en_pos = lower.find("en");
            match (pt_pos, en_pos) {
                (Some(p), Some(e)) if e < p => return Lang::En,
                (Some(_), _) => return Lang::Pt,
                _ => {}
            }
        }
        Lang::En
    }

    pub fn t(self, key: &str) -> &'static str {
        tr(self, key)
    }

    /// Translate a flash code like `deck_created` (stored without the `flash_` prefix).
    pub fn flash(self, code: &str) -> Option<&'static str> {
        let key = format!("flash_{code}");
        let s = tr(self, &key);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

macro_rules! translations {
    ($( $key:ident => ($en:expr, $pt:expr) ),* $(,)?) => {
        pub fn tr(lang: Lang, key: &str) -> &'static str {
            match (lang, key) {
                $( (Lang::En, stringify!($key)) => $en, (Lang::Pt, stringify!($key)) => $pt, )*
                _ => "",
            }
        }
    };
}

translations! {
    // Global / shell
    app_tagline => ("Image occlusion flashcards with FSRS scheduling", "Flashcards com oclusão de imagem e repetição espaçada FSRS"),
    nav_decks => ("Decks", "Baralhos"),
    nav_stats => ("Statistics", "Estatísticas"),
    lang_label => ("Language", "Idioma"),
    theme_toggle_hint => ("Switch between light and dark theme", "Alternar entre tema claro e escuro"),
    theme_light => ("Light", "Claro"),
    theme_dark => ("Dark", "Escuro"),
    footer_line => ("Self-hosted flashcards · Your data stays on this machine", "Flashcards auto-hospedados · Seus dados ficam nesta máquina"),
    book_contents => ("Contents", "Sumário"),
    book_ledger => ("Ledger", "Registro"),
    review_reveal_answer => ("Reveal answer", "Revelar resposta"),
    book_end_of_chapter => ("End of chapter", "Fim do capítulo"),
    book_editor_guide => ("Editor's notes", "Notas do editor"),
    book_prev_leaf => ("Previous page", "Página anterior"),
    book_next_leaf => ("Next page", "Próxima página"),
    book_edge_page => ("Page", "Página"),
    book_turning => ("Turning the page…", "Virando a página…"),
    back => ("Back", "Voltar"),
    cancel => ("Cancel", "Cancelar"),
    save => ("Save", "Salvar"),
    edit => ("Edit", "Editar"),
    edit_note => ("Edit", "Editar"),
    delete => ("Delete", "Excluir"),
    error => ("Something went wrong", "Algo deu errado"),
    not_found_title => ("Page not found", "Página não encontrada"),
    not_found_body => ("The page you are looking for does not exist or was moved.", "A página que você procura não existe ou foi movida."),
    go_home => ("Go to decks", "Ir para os baralhos"),
    word_card => ("card", "cartão"),
    word_cards => ("cards", "cartões"),
    word_note => ("note", "nota"),
    word_notes => ("notes", "notas"),
    word_shape => ("shape", "forma"),
    word_shapes => ("shapes", "formas"),
    word_file => ("file", "arquivo"),
    word_files => ("files", "arquivos"),

    // Flash messages
    flash_deck_created => ("Deck created.", "Baralho criado."),
    flash_deck_updated => ("Deck settings saved.", "Configurações do baralho salvas."),
    flash_deck_deleted => ("Deck deleted.", "Baralho excluído."),
    flash_note_created => ("Note added and cards generated.", "Nota adicionada e cartões gerados."),
    flash_note_updated => ("Note updated.", "Nota atualizada."),
    flash_note_deleted => ("Note deleted.", "Nota excluída."),
    flash_review_undone => ("Last review undone.", "Última revisão desfeita."),

    // Decks list
    decks_title => ("Decks", "Baralhos"),
    decks_subtitle => ("Choose a deck to study or manage its cards.", "Escolha um baralho para estudar ou gerenciar seus cartões."),
    new_deck => ("New deck", "Novo baralho"),
    deck_name => ("Name", "Nome"),
    deck_name_placeholder => ("e.g. Human anatomy", "ex.: Anatomia humana"),
    deck_description => ("Description (optional)", "Descrição (opcional)"),
    deck_description_placeholder => ("What is this deck about?", "Sobre o que é este baralho?"),
    create_deck => ("Create deck", "Criar baralho"),
    no_decks_title => ("No decks yet", "Nenhum baralho ainda"),
    no_decks_body => ("Create your first deck to start adding image occlusion and classic flashcards.", "Crie seu primeiro baralho para começar a adicionar flashcards de oclusão de imagem e cartões clássicos."),
    study => ("Study", "Estudar"),
    open_deck => ("Open", "Abrir"),
    badge_new => ("New", "Novos"),
    badge_learning => ("Learning", "Aprendendo"),
    badge_due => ("Due", "Para revisar"),
    badge_total => ("Total", "Total"),
    all_caught_up => ("All caught up", "Tudo em dia"),
    deck_due_count_hint => ("Cards ready to study right now", "Cartões prontos para estudar agora"),
    deck_empty_hint => ("No cards in this deck yet", "Ainda não há cartões neste baralho"),

    // Deck detail
    add_note => ("Add note", "Adicionar nota"),
    study_now => ("Study now", "Estudar agora"),
    view_notes => ("View notes", "Visualizar notas"),
    view_note => ("View", "Visualizar"),
    deck_settings => ("Deck settings", "Configurações do baralho"),
    notes_section => ("Notes", "Notas"),
    search_notes_placeholder => ("Search notes or tags…", "Buscar notas ou tags…"),
    search => ("Search", "Buscar"),
    no_notes_title => ("No notes in this deck", "Nenhuma nota neste baralho"),
    no_notes_body => ("Add your first note — text, image Q&A, or an image with occluded regions.", "Adicione sua primeira nota — texto, imagem com pergunta e resposta ou uma imagem com regiões ocultas."),
    no_search_results => ("No notes match your search.", "Nenhuma nota corresponde à busca."),
    confirm_delete_note => ("Delete this note, all of its cards and its review history?", "Excluir esta nota, todos os seus cartões e seu histórico de revisões?"),
    confirm_delete_deck => ("Delete this deck with all its notes, cards and review history? This cannot be undone.", "Excluir este baralho com todas as notas, cartões e histórico de revisões? Isso não pode ser desfeito."),
    card_state_due_now => ("Due now", "Para agora"),
    card_state_due_in => ("Due in", "Vence em"),
    card_state_new => ("New", "Novo"),
    card_state_learning_now => ("Learning · due now", "Aprendendo · para agora"),
    card_state_learning_in => ("Learning · due in", "Aprendendo · vence em"),
    cards_in_note => ("Cards", "Cartões"),
    tags_label => ("Tags", "Tags"),
    next_due_label => ("Next due", "Próximo vencimento"),
    created_label => ("Created", "Criada"),
    no_tags => ("No tags", "Sem tags"),

    // Deck settings
    setting_name => ("Deck name", "Nome do baralho"),
    setting_description => ("Description", "Descrição"),
    fsrs_section => ("FSRS scheduling", "Agendamento FSRS"),
    setting_retention => ("Desired retention", "Retenção desejada"),
    setting_retention_help => ("Probability of recalling a card when it comes due. 0.90 is the Anki default.", "Probabilidade de lembrar um cartão quando ele vencer. 0,90 é o padrão do Anki."),
    setting_new_per_day => ("New cards per day", "Novos cartões por dia"),
    setting_reviews_per_day => ("Maximum reviews per day", "Máximo de revisões por dia"),
    setting_learning_steps => ("Learning steps (minutes)", "Etapas de aprendizagem (minutos)"),
    setting_learning_steps_help => ("Comma-separated delays, e.g. 1, 10.", "Atrasos separados por vírgula, ex.: 1, 10."),
    setting_relearning_steps => ("Relearning steps (minutes)", "Etapas de reaprendizagem (minutos)"),
    setting_relearning_steps_help => ("Used after a lapse (Again on a review card).", "Usadas após um esquecimento (De novo em um cartão em revisão)."),
    save_settings => ("Save settings", "Salvar configurações"),
    danger_zone => ("Danger zone", "Zona de perigo"),
    delete_deck => ("Delete deck", "Excluir baralho"),

    // Validation / errors
    err_deck_name => ("Deck name cannot be empty.", "O nome do baralho não pode ficar vazio."),
    err_deck_name_long => ("Deck name is too long (max 120 characters).", "O nome do baralho é longo demais (máximo de 120 caracteres)."),
    err_retention => ("Desired retention must be between 0.70 and 0.99.", "A retenção desejada deve ficar entre 0,70 e 0,99."),
    err_new_per_day => ("New cards per day must be between 0 and 9999.", "Novos cartões por dia devem ficar entre 0 e 9999."),
    err_reviews_per_day => ("Maximum reviews per day must be between 0 and 99999.", "O máximo de revisões por dia deve ficar entre 0 e 99999."),
    err_steps => ("Steps must be comma-separated minutes between 1 and 1440.", "As etapas devem ser minutos separados por vírgula, entre 1 e 1440."),
    err_steps_count => ("Use between 0 and 6 steps.", "Use entre 0 e 6 etapas."),
    err_note_not_found => ("Note not found.", "Nota não encontrada."),
    err_deck_not_found => ("Deck not found.", "Baralho não encontrado."),
    err_card_not_found => ("Card not found.", "Cartão não encontrado."),
    err_media_not_found => ("One of the selected images no longer exists. Please upload it again.", "Uma das imagens selecionadas não existe mais. Envie-a novamente."),
    err_image_required => ("Upload an image for this note.", "Envie uma imagem para esta nota."),
    err_occlusion_image_required => ("Upload a base image for the occlusion note.", "Envie uma imagem base para a nota de oclusão."),
    err_occlusion_shapes_required => ("Draw at least one occlusion shape on the image.", "Desenhe pelo menos uma forma de oclusão na imagem."),
    err_occlusion_shapes_invalid => ("Some occlusion shapes are invalid. Try redrawing them.", "Algumas formas de oclusão são inválidas. Tente desenhá-las novamente."),
    err_front_back_required => ("Front and back cannot be empty.", "Frente e verso não podem ficar vazios."),
    err_image_qa_required => ("Provide a question (text or image) and an answer (text or image), and include at least one image.", "Informe uma pergunta (texto ou imagem) e uma resposta (texto ou imagem), incluindo pelo menos uma imagem."),
    err_rating_invalid => ("Invalid rating.", "Avaliação inválida."),
    err_note_type => ("Unknown note type.", "Tipo de nota desconhecido."),
    err_mode => ("Unknown occlusion mode.", "Modo de oclusão desconhecido."),
    err_too_many_shapes => ("Too many shapes (limit 300).", "Muitas formas (limite de 300)."),
    err_no_undo => ("There is no review to undo.", "Não há revisão para desfazer."),
    err_text_too_long => ("Some text is too long (limit 20,000 characters).", "Algum texto é longo demais (limite de 20.000 caracteres)."),
    err_upload_type => ("Unsupported image type. Use PNG, JPEG, WebP or GIF.", "Tipo de imagem não suportado. Use PNG, JPEG, WebP ou GIF."),
    err_upload_size => ("Image is too large (max 15 MB).", "A imagem é grande demais (máximo de 15 MB)."),
    err_upload_invalid => ("Could not read that image. The file may be corrupted.", "Não foi possível ler a imagem. O arquivo pode estar corrompido."),
    err_upload_empty => ("No image received.", "Nenhuma imagem recebida."),
    err_upload_save => ("Could not save the image.", "Não foi possível salvar a imagem."),
    err_invalid_id => ("Invalid identifier.", "Identificador inválido."),
    err_no_file => ("Choose an image to upload.", "Escolha uma imagem para enviar."),
    error_db => ("An unexpected server error occurred. Check the server logs for details.", "Ocorreu um erro inesperado no servidor. Verifique os logs do servidor."),
    err_too_many_tags => ("Too many tags (limit 30).", "Muitas tags (limite de 30)."),
    next_card_due => ("Next card in", "Próximo cartão em"),

    // Note viewer
    note_viewer_title => ("Note", "Nota"),
    note_details => ("Details", "Detalhes"),
    images_label => ("Images", "Imagens"),
    no_image => ("No image uploaded.", "Nenhuma imagem enviada."),
    image_unavailable => ("Image unavailable.", "Imagem indisponível."),
    previous_note => ("Previous note", "Nota anterior"),
    next_note => ("Next note", "Próxima nota"),
    download_image => ("Download image", "Baixar imagem"),
    download_image_occluded => ("Download with occlusion", "Baixar com oclusão"),
    download_question_image => ("Download question image", "Baixar imagem da pergunta"),
    download_answer_image => ("Download answer image", "Baixar imagem da resposta"),
    note_view_unoccluded_hint => ("Image shown without occlusion masks.", "Imagem exibida sem as máscaras de oclusão."),

    // Note editor
    new_note_title => ("New note", "Nova nota"),
    edit_note_title => ("Edit note", "Editar nota"),
    choose_type => ("Note type", "Tipo de nota"),
    type_basic => ("Basic", "Básico"),
    type_basic_desc => ("Classic front → back text card.", "Cartão clássico de texto frente → verso."),
    type_basic_reversed => ("Basic (and reversed)", "Básico (e invertido)"),
    type_basic_reversed_desc => ("Creates two cards: front → back and back → front.", "Cria dois cartões: frente → verso e verso → frente."),
    type_image_qa => ("Image Q&A", "Imagem P&R"),
    type_image_qa_desc => ("Question and answer with images on either side.", "Pergunta e resposta com imagens em cada lado."),
    type_image_occlusion => ("Image occlusion", "Oclusão de imagem"),
    type_image_occlusion_desc => ("Hide shapes on an image and recall what is underneath.", "Oculte formas em uma imagem e lembre o que está embaixo."),
    field_front => ("Front", "Frente"),
    field_back => ("Back", "Verso"),
    field_question => ("Question", "Pergunta"),
    field_answer => ("Answer", "Resposta"),
    field_question_image => ("Question image", "Imagem da pergunta"),
    field_answer_image => ("Answer image (optional)", "Imagem da resposta (opcional)"),
    field_tags => ("Tags", "Tags"),
    field_tags_help => ("Separate tags with commas.", "Separe as tags por vírgulas."),
    field_tags_placeholder => ("anatomy, chapter 3", "anatomia, capítulo 3"),
    placeholder_front => ("What do you want to be asked?", "O que você quer que seja perguntado?"),
    placeholder_back => ("The answer shown on the back.", "A resposta mostrada no verso."),
    placeholder_question => ("Optional question text…", "Texto da pergunta (opcional)…"),
    placeholder_answer => ("Optional answer text…", "Texto da resposta (opcional)…"),
    cards_generated_hint => ("Each shape becomes its own card in the guess-one modes. “Hide all, reveal all” makes a single card.", "Cada forma gera um cartão nos modos de adivinhar uma. “Ocultar tudo, revelar tudo” gera um único cartão."),
    save_note => ("Save note", "Salvar nota"),
    create_note => ("Add note", "Adicionar nota"),
    back_to_deck => ("Back to deck", "Voltar ao baralho"),
    note_type_locked_hint => ("To change the note type, delete this note and create a new one.", "Para mudar o tipo de nota, exclua esta nota e crie uma nova."),
    occlusion_editor_title => ("Occlusion editor", "Editor de oclusão"),
    occlusion_mode_label => ("Review mode", "Modo de revisão"),
    mode_hide_all_guess_one => ("Hide all, guess one", "Ocultar tudo, adivinhar uma"),
    mode_hide_all_guess_one_desc => ("All shapes are covered and one highlighted shape is your target on each card.", "Todas as formas ficam cobertas e uma forma destacada é o alvo em cada cartão."),
    mode_hide_one_guess_one => ("Hide one, guess one", "Ocultar uma, adivinhar uma"),
    mode_hide_one_guess_one_desc => ("Only one shape is covered per card; the rest of the image stays visible as context.", "Apenas uma forma fica coberta por cartão; o resto da imagem fica visível como contexto."),
    mode_hide_all_reveal_all => ("Hide all, reveal all", "Ocultar tudo, revelar tudo"),
    mode_hide_all_reveal_all_desc => ("All shapes are covered at once and revealed together — a single card.", "Todas as formas ficam cobertas de uma vez e são reveladas juntas — um único cartão."),
    occlusion_header => ("Header (optional)", "Cabeçalho (opcional)"),
    occlusion_header_placeholder => ("Shown above the image, e.g. “Identify the highlighted structure”", "Mostrado acima da imagem, ex.: “Identifique a estrutura destacada”"),
    occlusion_extra => ("Back extra (optional)", "Extra do verso (opcional)"),
    occlusion_extra_placeholder => ("Explanation or mnemonic shown after the answer", "Explicação ou mnemônico mostrado após a resposta"),
    occlusion_image_label => ("Image", "Imagem"),
    upload_image => ("Upload image", "Enviar imagem"),
    replace_image => ("Replace image", "Trocar imagem"),
    uploading => ("Uploading…", "Enviando…"),
    upload_hint => ("PNG, JPEG, WebP or GIF · up to 15 MB", "PNG, JPEG, WebP ou GIF · até 15 MB"),
    drop_hint => ("or drop an image here", "ou solte uma imagem aqui"),
    tool_select => ("Select / move", "Selecionar / mover"),
    tool_rect => ("Rectangle", "Retângulo"),
    tool_ellipse => ("Ellipse", "Elipse"),
    tool_polygon => ("Polygon", "Polígono"),
    tool_undo => ("Undo", "Desfazer"),
    tool_clear => ("Clear all", "Limpar tudo"),
    tool_delete => ("Delete selected", "Excluir selecionada"),
    shapes_label => ("Shapes", "Formas"),
    shapes_empty => ("No shapes yet.", "Nenhuma forma ainda."),
    editor_empty => ("Upload an image to start drawing occlusion shapes.", "Envie uma imagem para começar a desenhar as formas de oclusão."),
    hint_select => ("Click a shape to select it. Drag to move it. Delete removes it.", "Clique em uma forma para selecioná-la. Arraste para movê-la. Delete remove."),
    hint_rect => ("Drag on the image to draw a rectangle.", "Arraste sobre a imagem para desenhar um retângulo."),
    hint_ellipse => ("Drag on the image to draw an ellipse.", "Arraste sobre a imagem para desenhar uma elipse."),
    hint_polygon => ("Click to add points. Click the first point, double-click, or press Enter to finish. Esc cancels.", "Clique para adicionar pontos. Clique no primeiro ponto, dê dois cliques ou pressione Enter para finalizar. Esc cancela."),
    image_alt => ("Flashcard image", "Imagem do flashcard"),
    remove_image => ("Remove", "Remover"),
    selected_prefix => ("Selected", "Selecionada"),
    edit_keeps_schedule_hint => ("Existing shapes keep their review history when you edit this note.", "As formas existentes mantêm seu histórico de revisão ao editar esta nota."),

    // Review
    review_label => ("Review", "Revisão"),
    show_answer => ("Show answer", "Mostrar resposta"),
    rating_again => ("Again", "De novo"),
    rating_hard => ("Hard", "Difícil"),
    rating_good => ("Good", "Bom"),
    rating_easy => ("Easy", "Fácil"),
    review_undo => ("Undo", "Desfazer"),
    review_undo_hint => ("Undo last review (U)", "Desfazer última revisão (U)"),
    review_question_label => ("Question", "Pergunta"),
    review_answer_label => ("Answer", "Resposta"),
    occl_instruction_guess_one => ("Which structure is hidden under the highlighted mask?", "Qual estrutura está escondida sob a máscara destacada?"),
    occl_instruction_hide_all => ("Recall everything hidden under the masks.", "Lembre tudo o que está escondido sob as máscaras."),
    occl_instruction_hide_one => ("What is hidden under the mask?", "O que está escondido sob a máscara?"),
    review_done_title => ("Session complete!", "Sessão concluída!"),
    review_done_body => ("You're all caught up for now. Come back later for more reviews.", "Você está em dia por enquanto. Volte mais tarde para mais revisões."),
    review_done_more_new => ("You've reached today's new-card limit. More cards are available tomorrow.", "Você atingiu o limite de novos cartões de hoje. Mais cartões estarão disponíveis amanhã."),
    review_done_more_reviews => ("You've reached today's review limit. More cards are available tomorrow.", "Você atingiu o limite de revisões de hoje. Mais cartões estarão disponíveis amanhã."),
    review_keyboard_hint_question => ("Press Space to reveal the answer", "Pressione Espaço para revelar a resposta"),
    review_keyboard_hint_answer => ("Press 1–4 to grade · U to undo", "Pressione 1–4 para avaliar · U para desfazer"),
    review_undo_none => ("Nothing to undo", "Nada para desfazer"),
    review_remaining_new => ("new", "novos"),
    review_remaining_learning => ("learning", "aprendendo"),
    review_remaining_due => ("due", "para revisar"),
    review_preview_again => ("Again", "De novo"),
    review_preview_hard => ("Hard", "Difícil"),
    review_preview_good => ("Good", "Bom"),
    review_preview_easy => ("Easy", "Fácil"),
    review_retention_hint => ("Desired retention", "Retenção desejada"),

    // Stats
    stats_title => ("Statistics", "Estatísticas"),
    stats_subtitle => ("A quick look at your collection and recent reviews.", "Uma visão rápida da sua coleção e das revisões recentes."),
    stat_total_cards => ("Total cards", "Total de cartões"),
    stat_due_now => ("Due now", "Para agora"),
    stat_new_available => ("New available today", "Novos disponíveis hoje"),
    stat_reviews_today => ("Reviews today", "Revisões hoje"),
    stat_retention_30d => ("Retention (30 days)", "Retenção (30 dias)"),
    stat_retention_help => ("Share of reviews rated Hard, Good or Easy.", "Proporção de revisões avaliadas como Difícil, Bom ou Fácil."),
    stats_by_deck => ("Your decks", "Seus baralhos"),
    stats_last_14_days => ("Reviews in the last 14 days", "Revisões nos últimos 14 dias"),
    stats_legend_correct => ("Correct (Hard / Good / Easy)", "Acertos (Difícil / Bom / Fácil)"),
    stats_legend_again => ("Again", "De novo"),
    stats_no_reviews => ("No reviews yet. Study a deck to see your history here.", "Nenhuma revisão ainda. Estude um baralho para ver seu histórico aqui."),
    stats_bar_title => ("correct of", "acertos de"),
    stats_retention_na => ("Not enough data yet", "Dados insuficientes ainda"),
    stats_cards_column => ("Cards", "Cartões"),
    stats_deck_empty => ("No decks yet.", "Nenhum baralho ainda."),
    stats_today => ("Today", "Hoje"),
    stats_unit_reviews => ("reviews", "revisões"),

    // Storage, backups and cloud sync
    nav_storage => ("Storage", "Armazenamento"),
    storage_title => ("Storage & backups", "Armazenamento e backups"),
    storage_subtitle => ("Durable copies of your collection, verified by SHA-256.", "Cópias duráveis da sua coleção, verificadas por SHA-256."),
    storage_overview_title => ("Live collection", "Coleção em uso"),
    storage_data_dir => ("Data directory", "Diretório de dados"),
    storage_backup_dir => ("Backup directory", "Diretório de backups"),
    storage_db_size => ("Database size", "Tamanho do banco"),
    storage_media_stats => ("Media files", "Arquivos de mídia"),
    storage_schedule => ("Automatic snapshots", "Snapshots automáticos"),
    storage_schedule_hours => ("Every %s hours", "A cada %s horas"),
    storage_schedule_off => ("Disabled", "Desativado"),
    storage_backups_title => ("Archives", "Arquivos"),
    storage_backups_subtitle => ("Each archive is a ZIP with the database, media and a SHA-256 manifest.", "Cada arquivo é um ZIP com o banco, as mídias e um manifesto SHA-256."),
    storage_backup_now => ("Create backup now", "Criar backup agora"),
    storage_restore_upload => ("Restore from file", "Restaurar de arquivo"),
    storage_restore_hint => ("Upload a FlashNote .zip archive. Every checksum is verified before anything is replaced.", "Envie um arquivo .zip do FlashNote. Cada checksum é verificado antes de substituir qualquer coisa."),
    storage_restore => ("Restore", "Restaurar"),
    storage_download => ("Download", "Baixar"),
    storage_delete => ("Delete", "Excluir"),
    storage_no_backups => ("No archives yet.", "Nenhum arquivo ainda."),
    storage_filename => ("Archive", "Arquivo"),
    storage_created => ("Created", "Criado"),
    storage_size => ("Size", "Tamanho"),
    storage_sha => ("SHA-256", "SHA-256"),
    storage_actions => ("Actions", "Ações"),
    storage_verify_ok => ("Checksum recorded", "Checksum registrado"),
    storage_cloud_title => ("Cloud sync", "Sincronização na nuvem"),
    storage_cloud_enabled => ("Connected to an S3-compatible bucket.", "Conectado a um bucket compatível com S3."),
    storage_cloud_disabled => ("Cloud sync is off. Set the FLASHNOTE_S3_* environment variables to enable it.", "A sincronização na nuvem está desativada. Defina as variáveis FLASHNOTE_S3_* para ativá-la."),
    storage_cloud_prefix => ("Bucket prefix", "Prefixo no bucket"),
    deck_download => ("Download deck", "Baixar baralho"),
    deck_download_hint => ("Download a ZIP with README.md, deck.json, notes/, cards.csv and images/.", "Baixar um ZIP com README.md, deck.json, notes/, cards.csv e images/."),
    storage_cloud_upload => ("Back up & upload", "Fazer backup e enviar"),
    storage_cloud_pull => ("Pull latest & restore", "Baixar o mais recente e restaurar"),
    storage_cloud_pull_confirm => ("Download the latest remote archive and replace the live collection with it?", "Baixar o arquivo remoto mais recente e substituir a coleção em uso por ele?"),
    storage_confirm_restore => ("Restore this archive? A safety backup of the current collection is created first.", "Restaurar este arquivo? Um backup de segurança da coleção atual será criado antes."),
    storage_confirm_delete => ("Delete this archive? This cannot be undone.", "Excluir este arquivo? Isso não pode ser desfeito."),
    error_storage => ("The storage operation failed. Check the server log and the data directory permissions.", "A operação de armazenamento falhou. Verifique o log do servidor e as permissões do diretório de dados."),
    err_archive_required => ("Choose a FlashNote .zip archive to restore.", "Escolha um arquivo .zip do FlashNote para restaurar."),
    err_cloud_disabled => ("Cloud sync is not configured on this server.", "A sincronização na nuvem não está configurada neste servidor."),
    err_download_failed => ("Could not generate the download.", "Não foi possível gerar o download."),
    flash_backup_created => ("Backup created and verified with SHA-256.", "Backup criado e verificado com SHA-256."),
    flash_backup_deleted => ("Backup deleted.", "Backup excluído."),
    flash_backup_restored => ("Collection restored from the archive.", "Coleção restaurada a partir do arquivo."),
    flash_cloud_uploaded => ("Backup created and uploaded to the cloud bucket.", "Backup criado e enviado ao bucket na nuvem."),
    flash_cloud_pulled => ("Latest cloud backup downloaded and restored.", "Backup mais recente baixado da nuvem e restaurado."),

    // Import
    import_title => ("Import", "Importar"),
    import_subtitle => ("Bring notes in from a FlashNote export, Anki package, CSV/TSV or Markdown file.", "Traga notas de uma exportação do FlashNote, pacote do Anki, CSV/TSV ou arquivo Markdown."),
    import_link => ("Import", "Importar"),
    import_merge_button => ("Import / merge", "Importar / mesclar"),
    import_file_label => ("File", "Arquivo"),
    import_file_hint => ("FlashNote .zip, Anki .apkg/.colpkg, .csv/.tsv or .md/.markdown · up to 128 MB", "FlashNote .zip, Anki .apkg/.colpkg, .csv/.tsv ou .md/.markdown · até 128 MB"),
    import_target_label => ("Destination", "Destino"),
    import_target_new => ("Create a new deck", "Criar um novo baralho"),
    import_merge_into => ("Merge into: ", "Mesclar em: "),
    import_name_label => ("New deck name (optional)", "Nome do novo baralho (opcional)"),
    import_name_placeholder => ("Defaults to the file or deck name", "Usa o nome do arquivo ou do baralho por padrão"),
    import_name_help => ("Only used when creating a new deck. When merging, duplicate notes are skipped.", "Usado apenas ao criar um novo baralho. Ao mesclar, notas duplicadas são ignoradas."),
    import_submit => ("Import", "Importar"),
    import_formats_title => ("Supported formats", "Formatos suportados"),
    import_format_deck_title => ("FlashNote deck (.zip)", "Baralho FlashNote (.zip)"),
    import_format_deck_body => ("Restores deck settings, every note type, tags, images and card scheduling. Choose an existing deck to merge into it.", "Restaura configurações do baralho, todos os tipos de nota, tags, imagens e agendamento dos cartões. Escolha um baralho existente para mesclar."),
    import_format_anki_title => ("Anki package (.apkg / .colpkg)", "Pacote Anki (.apkg / .colpkg)"),
    import_format_anki_body => ("Imports Basic, Basic reversed, Cloze and image-bearing cards with an approximation of their scheduling. Image Occlusion note types are not supported yet.", "Importa cartões Básico, Básico invertido, Omissão de texto (Cloze) e cartões com imagens com uma aproximação do agendamento. Tipos de nota de Oclusão de Imagem ainda não são suportados."),
    import_format_csv_title => ("CSV / TSV", "CSV / TSV"),
    import_format_csv_body => ("Comma, semicolon, tab or pipe separated. Recognized headers: Front/Back, Question/Answer, Type, Tags. Anki-style #separator and #columns comments are supported.", "Separado por vírgula, ponto e vírgula, tabulação ou barra vertical. Cabeçalhos reconhecidos: Frente/Verso, Pergunta/Resposta, Tipo, Tags. Comentários #separator e #columns do estilo Anki são suportados."),
    import_format_markdown_title => ("Markdown (.md)", "Markdown (.md)"),
    import_format_markdown_body => ("Use ## Front / ## Back or ## Question / ## Answer sections, separated by ---. Simple Front:/Back: or Q:/A: blocks also work.", "Use seções ## Frente / ## Verso ou ## Pergunta / ## Resposta, separadas por ---. Blocos simples Frente:/Verso: ou P:/R: também funcionam."),
    import_limits_title => ("Safety & atomicity", "Segurança e atomicidade"),
    import_limits_body => ("Uploads are parsed in memory, archives are checked for unsafe paths and size limits, and images are validated like normal uploads. An import either completes fully or leaves your collection untouched.", "Os envios são analisados em memória, arquivos compactados são verificados contra caminhos inseguros e limites de tamanho, e imagens são validadas como envios normais. A importação conclui por completo ou deixa sua coleção intacta."),
    import_done_title => ("Import complete", "Importação concluída"),
    import_result_notes => ("Notes added", "Notas adicionadas"),
    import_result_skipped => ("Duplicate notes skipped", "Notas duplicadas ignoradas"),
    import_result_cards => ("Cards added", "Cartões adicionados"),
    import_result_images => ("Images added", "Imagens adicionadas"),
    import_open_deck => ("Open deck", "Abrir baralho"),
    import_another => ("Import another file", "Importar outro arquivo"),
    err_import_no_file => ("Choose a file to import.", "Escolha um arquivo para importar."),
    err_import_too_large => ("The uploaded file is too large (max 128 MB).", "O arquivo enviado é grande demais (máximo de 128 MB)."),
    err_import_empty => ("The file does not contain any notes to import.", "O arquivo não contém notas para importar."),
    err_import_name => ("Enter a valid deck name for the imported deck.", "Informe um nome válido para o baralho importado."),
    err_import_target => ("The deck selected for merging no longer exists.", "O baralho selecionado para mesclar não existe mais."),
    err_import_unsupported => ("Unsupported file. Choose a FlashNote deck ZIP, Anki package, CSV/TSV or Markdown file.", "Arquivo não suportado. Escolha um ZIP de baralho FlashNote, pacote Anki, CSV/TSV ou arquivo Markdown."),
    err_import_invalid_zip => ("The ZIP archive is invalid or contains unsafe paths.", "O arquivo ZIP é inválido ou contém caminhos inseguros."),
    err_import_invalid_deck => ("The FlashNote deck file is invalid or corrupted.", "O arquivo de baralho FlashNote é inválido ou está corrompido."),
    err_import_invalid_note => ("One of the notes is invalid or missing required fields.", "Uma das notas é inválida ou está sem campos obrigatórios."),
    err_import_invalid_csv => ("The CSV file is malformed or lacks valid front/back columns.", "O arquivo CSV está malformado ou não tem colunas válidas de frente/verso."),
    err_import_invalid_markdown => ("The Markdown file is malformed or lacks front/back sections.", "O arquivo Markdown está malformado ou não tem seções de frente/verso."),
    err_import_invalid_anki => ("The Anki package does not contain a valid collection.", "O pacote Anki não contém uma coleção válida."),
    err_import_unsupported_content => ("The Anki package contains a note type that is not supported (such as Image Occlusion).", "O pacote Anki contém um tipo de nota não suportado (como Oclusão de Imagem)."),
    err_import_image => ("One of the images is invalid, too large or has an unsupported format.", "Uma das imagens é inválida, grande demais ou tem formato não suportado."),
    err_import_limit => ("The import exceeds the allowed limits for notes, cards, files or total size.", "A importação excede os limites permitidos de notas, cartões, arquivos ou tamanho total."),
    err_import_failed => ("The import failed. No changes were saved.", "A importação falhou. Nenhuma alteração foi salva."),
    err_import_bad_upload => ("Could not read the uploaded form. Try again with a smaller file.", "Não foi possível ler o formulário enviado. Tente novamente com um arquivo menor."),

    // JS-only (passed through the i18n JSON blob)
    js_uploading => ("Uploading…", "Enviando…"),
    js_upload_failed => ("Upload failed.", "Falha no envio."),
    js_drop_here => ("Drop the image to upload", "Solte a imagem para enviar"),
    js_selected_shape => ("Selected shape", "Forma selecionada"),
    js_no_selection => ("No shape selected", "Nenhuma forma selecionada"),
    js_confirm_clear => ("Remove all shapes?", "Remover todas as formas?"),
    js_polygon_need_points => ("A polygon needs at least 3 points.", "Um polígono precisa de pelo menos 3 pontos."),
    js_unsupported_image => ("Unsupported image type. Use PNG, JPEG, WebP or GIF.", "Tipo de imagem não suportado. Use PNG, JPEG, WebP ou GIF."),
    js_image_ready => ("Image ready. Pick a tool and draw on it.", "Imagem pronta. Escolha uma ferramenta e desenhe."),
    js_image_too_large => ("Image is too large (max 15 MB).", "A imagem é grande demais (máximo de 15 MB)."),
    js_too_many_shapes => ("Too many shapes (limit 300).", "Muitas formas (limite de 300)."),
}

/// Format a duration (in seconds) the way flashcard apps preview intervals.
pub fn format_duration(lang: Lang, secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 3600 {
        let m = ((secs as f64) / 60.0).round().max(1.0) as i64;
        return format!("{m} min");
    }
    if secs < 86_400 {
        let h = ((secs as f64) / 3600.0).round().max(1.0) as i64;
        return format!("{h} h");
    }
    let days = ((secs as f64) / 86_400.0).round().max(1.0) as i64;
    if days < 30 {
        return format!("{days} d");
    }
    if days < 365 {
        let months = ((days as f64) / 30.0).round().max(1.0) as i64;
        return match lang {
            Lang::En => format!("{months} mo"),
            Lang::Pt => {
                if months == 1 {
                    "1 mês".to_string()
                } else {
                    format!("{months} meses")
                }
            }
        };
    }
    let years = (days as f64) / 365.0;
    let y = if years >= 10.0 {
        format!("{:.0}", years)
    } else {
        let s = format!("{:.1}", years);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    match lang {
        Lang::En => format!("{y} y"),
        Lang::Pt => format!("{y} a"),
    }
}

pub fn plural(lang: Lang, n: i64, singular_key: &str, plural_key: &str) -> String {
    let w = if n == 1 { lang.t(singular_key) } else { lang.t(plural_key) };
    format!("{n} {w}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_keys_have_both_languages() {
        // Spot-check that a missing translation would be empty.
        for key in ["decks_title", "rating_good", "err_retention", "mode_hide_all_guess_one"] {
            assert!(!tr(Lang::En, key).is_empty(), "missing en {key}");
            assert!(!tr(Lang::Pt, key).is_empty(), "missing pt {key}");
        }
        assert_eq!(tr(Lang::En, "definitely_not_a_key"), "");
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(Lang::En, 60), "1 min");
        assert_eq!(format_duration(Lang::En, 600), "10 min");
        assert_eq!(format_duration(Lang::En, 3 * 86_400), "3 d");
        assert_eq!(format_duration(Lang::Pt, 60 * 86_400), "2 meses");
        assert_eq!(format_duration(Lang::En, 400 * 86_400), "1.1 y");
    }

    #[test]
    fn language_from_headers() {
        let mut h = HeaderMap::new();
        h.insert("accept-language", "pt-BR,pt;q=0.9,en;q=0.8".parse().unwrap());
        assert_eq!(Lang::from_headers(&h), Lang::Pt);
        h.insert("cookie", "foo=bar; lang=en".parse().unwrap());
        assert_eq!(Lang::from_headers(&h), Lang::En);
        h.insert("accept-language", "en-US,en;q=0.9,pt;q=0.5".parse().unwrap());
        h.remove("cookie");
        assert_eq!(Lang::from_headers(&h), Lang::En);
    }
}
