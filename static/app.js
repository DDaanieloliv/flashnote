/* FlashNote — small progressive enhancements (no build step, no dependencies). */
(function () {
  "use strict";

  function t(key, fallback) {
    var dict = window.FN_I18N || {};
    return typeof dict[key] === "string" && dict[key] ? dict[key] : fallback;
  }

  var ALLOWED_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];
  var MAX_BYTES = 15 * 1024 * 1024;

  function validateImage(file) {
    if (!file) return t("js_upload_failed", "Upload failed.");
    var name = file.name || "";
    var typeOk;
    if (file.type) {
      typeOk = ALLOWED_TYPES.indexOf(file.type) !== -1;
    } else {
      typeOk = /\.(png|jpe?g|webp|gif)$/i.test(name);
    }
    if (!typeOk) {
      return t("js_unsupported_image", "Unsupported image type. Use PNG, JPEG, WebP or GIF.");
    }
    if (file.size > MAX_BYTES) {
      return t("js_image_too_large", "Image is too large (max 15 MB).");
    }
    return "";
  }

  function uploadImage(file) {
    var fd = new FormData();
    fd.append("file", file, file.name || "image.png");
    return fetch("/api/media", {
      method: "POST",
      body: fd,
      headers: { Accept: "application/json" },
    }).then(
      function (res) {
        return res
          .json()
          .catch(function () {
            return null;
          })
          .then(function (data) {
            if (!res.ok || !data || !data.id) {
              throw new Error((data && data.error) || t("js_upload_failed", "Upload failed."));
            }
            return data;
          });
      },
      function () {
        throw new Error(t("js_upload_failed", "Upload failed."));
      }
    );
  }

  window.FlashNote = {
    t: t,
    validateImage: validateImage,
    uploadImage: uploadImage,
  };

  /* ------------------------------------------------------------------ *
   * Confirmations + duplicate-submit protection
   * ------------------------------------------------------------------ */

  function markSubmitting(form) {
    form.dataset.submitting = "1";
    var buttons = form.querySelectorAll('button[type="submit"], button:not([type])');
    for (var i = 0; i < buttons.length; i++) {
      var btn = buttons[i];
      if (!btn.disabled) {
        btn.dataset.fnDisabled = "1";
        btn.disabled = true;
      }
    }
  }

  document.addEventListener("submit", function (event) {
    var form = event.target;
    if (!form || form.tagName !== "FORM") return;

    if (form.dataset.submitting === "1") {
      event.preventDefault();
      return;
    }

    var message = form.getAttribute("data-confirm");
    if (message && !window.confirm(message)) {
      event.preventDefault();
      return;
    }

    // Preserve the clicked submit button's name/value: buttons get disabled
    // right below, and disabled controls are left out of the submitted data.
    var submitter = event.submitter;
    if (submitter && submitter.name) {
      var hidden = document.createElement("input");
      hidden.type = "hidden";
      hidden.name = submitter.name;
      hidden.value = submitter.value;
      hidden.dataset.fnSubmitter = "1";
      form.appendChild(hidden);
    }

    markSubmitting(form);
  });

  document.addEventListener("click", function (event) {
    var link = event.target && event.target.closest ? event.target.closest("a[data-confirm]") : null;
    if (!link) return;
    if (!window.confirm(link.getAttribute("data-confirm"))) {
      event.preventDefault();
    }
  });

  window.addEventListener("pageshow", function () {
    // Restore forms after back/forward cache restores or aborted navigations.
    var forms = document.querySelectorAll("form");
    for (var i = 0; i < forms.length; i++) {
      var form = forms[i];
      delete form.dataset.submitting;
      var restored = form.querySelectorAll("[data-fn-submitter]");
      for (var j = 0; j < restored.length; j++) restored[j].remove();
      var disabled = form.querySelectorAll('[data-fn-disabled="1"]');
      for (var k = 0; k < disabled.length; k++) {
        disabled[k].disabled = false;
        delete disabled[k].dataset.fnDisabled;
      }
    }
  });

  /* ------------------------------------------------------------------ *
   * Image upload widgets (Image Q&A fields)
   * ------------------------------------------------------------------ */

  function initImageField(root) {
    var hidden = root.querySelector(".image-id-input");
    var preview = root.querySelector(".image-preview");
    var previewImg = preview ? preview.querySelector("img") : null;
    var removeBtn = root.querySelector(".image-remove");
    var fileInput = root.querySelector(".image-file-input");
    var pickLabel = root.querySelector(".image-pick-label");
    var statusEl = root.querySelector(".upload-status");
    var errorEl = root.querySelector(".upload-error");
    var labelEmpty = root.dataset.labelEmpty || "Upload image";
    var labelReplace = root.dataset.labelReplace || "Replace image";

    function setError(message) {
      if (!errorEl) return;
      errorEl.textContent = message || "";
      errorEl.hidden = !message;
    }

    function setStatus(message) {
      if (statusEl) statusEl.textContent = message || "";
    }

    function applyMedia(media) {
      if (hidden) hidden.value = media.id;
      if (previewImg) previewImg.src = media.url;
      if (preview) preview.hidden = false;
      if (pickLabel) pickLabel.textContent = labelReplace;
      setError("");
    }

    if (fileInput) {
      fileInput.addEventListener("change", function () {
        var file = fileInput.files && fileInput.files[0];
        fileInput.value = "";
        if (!file) return;
        var invalid = validateImage(file);
        if (invalid) {
          setStatus("");
          setError(invalid);
          return;
        }
        setError("");
        setStatus(t("js_uploading", "Uploading…"));
        root.classList.add("is-uploading");
        uploadImage(file).then(
          function (media) {
            root.classList.remove("is-uploading");
            setStatus("");
            applyMedia(media);
          },
          function (err) {
            root.classList.remove("is-uploading");
            setStatus("");
            setError(err && err.message ? err.message : t("js_upload_failed", "Upload failed."));
          }
        );
      });
    }

    if (removeBtn) {
      removeBtn.addEventListener("click", function () {
        if (hidden) hidden.value = "";
        if (previewImg) previewImg.removeAttribute("src");
        if (preview) preview.hidden = true;
        if (pickLabel) pickLabel.textContent = labelEmpty;
        setError("");
        setStatus("");
      });
    }
  }

  /* ------------------------------------------------------------------ *
   * Review keyboard shortcuts
   * ------------------------------------------------------------------ */

  function isTypingTarget(target) {
    if (!target || !target.closest) return false;
    return !!target.closest('input, textarea, select, [contenteditable="true"]');
  }

  function isInteractiveTarget(target) {
    if (!target || !target.closest) return false;
    return !!target.closest('button, a, summary, input, textarea, select, [contenteditable="true"]');
  }

  function initReview() {
    var card = document.querySelector("[data-review-card]");
    if (!card) return;
    var showAnswer = card.dataset.showAnswer === "true";

    document.addEventListener("keydown", function (event) {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      if (isTypingTarget(event.target)) return;

      if (event.key === "u" || event.key === "U") {
        var undoForm = document.querySelector("[data-undo-form]");
        if (undoForm) {
          var undoBtn = undoForm.querySelector('button[type="submit"], button');
          if (undoBtn && !undoBtn.disabled) {
            event.preventDefault();
            undoBtn.click();
          }
        }
        return;
      }

      if (!showAnswer) {
        var isRevealKey = event.key === " " || event.code === "Space" || event.key === "Enter";
        if (!isRevealKey) return;
        if (isInteractiveTarget(event.target)) return;
        var showBtn = document.getElementById("show-answer-btn");
        if (showBtn) {
          event.preventDefault();
          showBtn.click();
          return;
        }
        var revealLink = document.querySelector(".book-unturned");
        if (revealLink) {
          event.preventDefault();
          revealLink.click();
        }
        return;
      }

      if (event.key === "1" || event.key === "2" || event.key === "3" || event.key === "4") {
        var rateBtn = document.querySelector('#rating-form .rate-btn[value="' + event.key + '"]');
        if (rateBtn && !rateBtn.disabled) {
          event.preventDefault();
          rateBtn.click();
        }
        return;
      }

    });
  }

  /* ------------------------------------------------------------------ *
   * Light / dark theme toggle
   * ------------------------------------------------------------------ */

  function initNoteViewer() {
    if (!document.querySelector("[data-viewer-prev], [data-viewer-next]")) return;
    document.addEventListener("keydown", function (event) {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      if (isTypingTarget(event.target)) return;
      var selector = null;
      if (event.key === "ArrowLeft") selector = "[data-viewer-prev]";
      else if (event.key === "ArrowRight") selector = "[data-viewer-next]";
      if (!selector) return;
      var link = document.querySelector(selector);
      if (!link) return;
      event.preventDefault();
      window.location.href = link.getAttribute("href");
    });
  }

  function initTheme() {
    var root = document.documentElement;
    var btn = document.querySelector("[data-theme-toggle]");
    if (!btn) return;

    function currentTheme() {
      return root.getAttribute("data-theme") === "dark" ? "dark" : "light";
    }

    function sync() {
      btn.setAttribute("aria-pressed", currentTheme() === "dark" ? "true" : "false");
    }

    sync();
    btn.addEventListener("click", function () {
      var next = currentTheme() === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try {
        localStorage.setItem("fn-theme", next);
      } catch (err) {}
      sync();
    });
  }

  /* ------------------------------------------------------------------ *
   * BookReader-style leaf edges + 2-up page-turn animation
   * ------------------------------------------------------------------ */

  function leafSlot(rawUrl) {
    var a = document.createElement("a");
    a.href = rawUrl;
    var path = a.pathname.replace(/\/+$/, "") || "/";
    var query = a.search || "";
    var parts = path.split("/").filter(Boolean);
    if (path === "/decks") return 0;
    if (parts[0] === "decks" && parts.length === 2) return 1;
    if (parts[0] === "decks" && parts[2] === "notes" && parts[3] === "new") {
      return query.indexOf("type=") !== -1 ? 3 : 2;
    }
    if (parts[0] === "decks" && parts[2] === "notes" && parts.length === 3) return 1;
    if (parts[0] === "decks" && parts[2] === "review") return 4;
    if (parts[0] === "review") return 4;
    if (parts[0] === "notes" && parts[2] === "edit") return 3;
    if (path === "/stats") return 5;
    if (parts[0] === "storage") return 6;
    return null;
  }

  function bookLeaves() {
    var book = document.querySelector(".book");
    if (!book) return [];
    return (book.getAttribute("data-book-leaves") || "").split(",").filter(Boolean).map(function (entry) {
      var idx = entry.indexOf(":");
      return { slot: parseInt(entry.slice(0, idx), 10), url: entry.slice(idx + 1) };
    }).filter(function (item) {
      return isFinite(item.slot) && item.url;
    });
  }

  function slotForHref(href) {
    var a = document.createElement("a");
    a.href = href;
    var key = a.pathname + a.search;
    var list = bookLeaves();
    for (var i = 0; i < list.length; i++) {
      var b = document.createElement("a");
      b.href = list[i].url;
      if (b.pathname + b.search === key) return list[i].slot;
    }
    return leafSlot(href);
  }

  function initLeafEdges(current) {
    var edges = document.querySelectorAll(".book-leaf-edge.is-turnable");
    for (var i = 0; i < edges.length; i++) initLeafEdge(edges[i], current);
  }

  function initLeafEdge(edge, current) {
    var bar = edge.querySelector(".br-leaf-edges__bar");
    var label = edge.querySelector(".br-leaf-edges__label");
    var slots = (edge.getAttribute("data-edge-slots") || "").split(",").map(Number);
    var urls = (edge.getAttribute("data-edge-urls") || "").split(",");
    var count = Math.min(slots.length, urls.length);
    var rightSide = edge.classList.contains("book-leaf-edge-right");
    var pageWord = t("book_edge_page", "Page");

    function targetAt(event) {
      if (!count) return null;
      var box = edge.getBoundingClientRect();
      var x = Math.max(0, Math.min(event.clientX - box.left, box.width));
      var idx = Math.floor(x / (box.width || 1) * count);
      if (idx < 0) idx = 0;
      if (idx >= count) idx = count - 1;
      return { slot: slots[idx], url: urls[idx], x: x, y: event.clientY - box.top };
    }

    function follow(event) {
      var target = targetAt(event);
      if (!target || !bar || !label) return;
      bar.style.display = "block";
      label.style.display = "block";
      bar.style.left = target.x + "px";
      if (rightSide) {
        label.style.left = target.x + "px";
        label.style.right = "auto";
      } else {
        label.style.right = (edge.offsetWidth - target.x) + "px";
        label.style.left = "auto";
      }
      label.style.top = target.y + "px";
      var folio = ("0" + (target.slot * 2 + 1)).slice(-2);
      label.textContent = pageWord + " " + folio;
      edge.setAttribute("href", target.url);
      edge.setAttribute("data-turn-distance", String(Math.abs(target.slot - current)));
    }

    function hide() {
      if (bar) bar.style.display = "none";
      if (label) label.style.display = "none";
    }

    edge.addEventListener("mouseenter", follow);
    edge.addEventListener("mousemove", follow);
    edge.addEventListener("mouseleave", hide);
  }

  var turning = false;
  var turnStage = null;
  var turnTimer = null;

  function clearTurn() {
    if (turnTimer) {
      window.clearTimeout(turnTimer);
      turnTimer = null;
    }
    if (turnStage && turnStage.parentNode) turnStage.parentNode.removeChild(turnStage);
    turnStage = null;
    turning = false;
  }

  function prefersReducedMotion() {
    return !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
  }

  function playTurn(distance, direction, done) {
    var book = document.querySelector(".book");
    if (!book || turning || prefersReducedMotion() || distance < 1) {
      done();
      return;
    }
    var spread = book.querySelector(".book-spread");
    var verso = book.querySelector(".book-page.is-verso:not(.is-single-page)");
    var recto = book.querySelector(".book-page.is-recto");
    if (!spread || !verso || !recto) {
      done();
      return;
    }

    turning = true;
    var vRect = verso.getBoundingClientRect();
    var rRect = recto.getBoundingClientRect();
    var stage = document.createElement("div");
    stage.className = "book-turn-stage" + (direction < 0 ? " is-backward" : "");
    stage.setAttribute("aria-hidden", "true");
    stage.style.left = "0";
    stage.style.top = "0";
    stage.style.width = window.innerWidth + "px";
    stage.style.height = window.innerHeight + "px";

    function addLeaf(rect, source, cls, z) {
      var wrap = document.createElement("div");
      wrap.className = "turn-leaf " + cls;
      wrap.style.left = rect.left + "px";
      wrap.style.top = rect.top + "px";
      wrap.style.width = rect.width + "px";
      wrap.style.height = rect.height + "px";
      wrap.style.zIndex = String(z);
      var page = source ? source.cloneNode(true) : document.createElement("section");
      if (!source) {
        page.className = "book-page " + cls;
        var head = (cls.indexOf("is-recto") !== -1 ? recto : verso).querySelector(".page-running-head");
        if (head) page.appendChild(head.cloneNode(true));
      } else {
        // Detach cloned controls from the live document's forms/ids so the
        // animation never alters what a pending form submission sends.
        var origControls = source.querySelectorAll("input,textarea,select,button,form");
        var copyControls = page.querySelectorAll("input,textarea,select,button,form");
        for (var j = 0; j < copyControls.length; j++) {
          var c = copyControls[j];
          var orig = origControls[j];
          c.removeAttribute("id");
          c.removeAttribute("name");
          c.removeAttribute("form");
          c.setAttribute("tabindex", "-1");
          if (orig && (c.tagName === "TEXTAREA" || c.tagName === "INPUT" || c.tagName === "SELECT")) {
            c.value = orig.value;
          }
        }
      }
      wrap.appendChild(page);
      stage.appendChild(wrap);
      return wrap;
    }

    var forward = direction > 0;
    // Advancing: the right (recto) leaf lifts from the gutter and turns left,
    // bringing the new verso in from -180deg on the left side.
    // Going back: the left (verso) leaf turns right, bringing the new recto in
    // from +180deg on the right side.
    var under = addLeaf(forward ? rRect : vRect, null, forward ? "is-recto" : "is-verso", 1);
    var facing = addLeaf(forward ? vRect : rRect, forward ? verso : recto, forward ? "is-verso" : "is-recto", 2);
    var entering = addLeaf(forward ? vRect : rRect, null, forward ? "is-verso" : "is-recto", 3);
    var exiting = addLeaf(forward ? rRect : vRect, forward ? recto : verso, forward ? "is-recto" : "is-verso", 4);

    document.body.appendChild(stage);
    turnStage = stage;

    var live = document.getElementById("fn-turn-status");
    if (live) live.textContent = t("book_turning", "Turning the page…");

    // BookReader 2-up timing: flipSpeed (400ms) + number of leaves being turned.
    var duration = 400 + Math.min(distance, 24);
    var opts = { duration: duration, easing: "ease-in", fill: "none" };
    var play = function (el, frames) {
      if (el && el.animate) el.animate(frames, opts);
    };

    if (forward) {
      exiting.style.transformOrigin = "left center";
      entering.style.transformOrigin = "right center";
      play(exiting, [{ transform: "rotateY(0deg)" }, { transform: "rotateY(-180deg)" }]);
      play(entering, [{ transform: "rotateY(180deg)" }, { transform: "rotateY(0deg)" }]);
    } else {
      exiting.style.transformOrigin = "right center";
      entering.style.transformOrigin = "left center";
      play(exiting, [{ transform: "rotateY(0deg)" }, { transform: "rotateY(180deg)" }]);
      play(entering, [{ transform: "rotateY(-180deg)" }, { transform: "rotateY(0deg)" }]);
    }

    turnTimer = window.setTimeout(function () {
      clearTurn();
      done();
    }, duration + 20);
  }

  function initBookTurns() {
    var book = document.querySelector(".book");
    var current = book ? parseInt(book.getAttribute("data-book-leaf"), 10) : NaN;
    initLeafEdges(current);

    var status = document.createElement("span");
    status.id = "fn-turn-status";
    status.className = "sr-only";
    status.setAttribute("aria-live", "polite");
    document.body.appendChild(status);

    window.addEventListener("pageshow", clearTurn);

    document.addEventListener("click", function (event) {
      if (event.defaultPrevented || event.button !== 0) return;
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      var link = event.target && event.target.closest ? event.target.closest("a[href]") : null;
      if (!link) return;
      if (link.hasAttribute("download") || link.target === "_blank" || link.hasAttribute("data-no-turn")) return;
      var href = link.getAttribute("href");
      if (!href || href.charAt(0) === "#" || /^(mailto:|javascript:|tel:)/i.test(href)) return;

      var dest;
      try {
        dest = new URL(href, window.location.href);
      } catch (err) {
        return;
      }
      if (dest.origin !== window.location.origin) return;
      if (/^\/(static|api|media|lang)\//.test(dest.pathname)) return;

      var target = slotForHref(dest.href);
      var override = link.getAttribute("data-turn-distance");
      var distance = isFinite(current) && target !== null
        ? Math.abs(target - current)
        : (override !== null ? parseInt(override, 10) : 0);
      if (!isFinite(distance) || distance < 1) return;

      var direction = isFinite(current) && target !== null
        ? (target > current ? 1 : -1)
        : (link.classList.contains("book-leaf-edge-right") ? 1 : -1);

      event.preventDefault();
      playTurn(distance, direction, function () {
        window.location.href = dest.href;
      });
    });

    document.addEventListener("submit", function (event) {
      if (event.defaultPrevented) return;
      var form = event.target;
      if (!form || form.tagName !== "FORM") return;
      var action = form.getAttribute("action") || window.location.pathname;
      var target = slotForHref(action);
      var distance = isFinite(current) && target !== null ? Math.abs(target - current) : 0;
      if (distance < 1) return;
      playTurn(distance, target > current ? 1 : -1, function () {});
    });
  }

  /* ------------------------------------------------------------------ *
   * Boot
   * ------------------------------------------------------------------ */

  function init() {
    var fields = document.querySelectorAll("[data-image-field]");
    for (var i = 0; i < fields.length; i++) initImageField(fields[i]);
    initTheme();
    initReview();
    initNoteViewer();
    initBookTurns();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
