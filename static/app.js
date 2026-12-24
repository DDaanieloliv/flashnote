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
   * Boot
   * ------------------------------------------------------------------ */

  function init() {
    var fields = document.querySelectorAll("[data-image-field]");
    for (var i = 0; i < fields.length; i++) initImageField(fields[i]);
    initReview();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
