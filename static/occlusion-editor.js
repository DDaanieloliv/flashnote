/* FlashNote — image occlusion shape editor (vanilla JS + SVG, no dependencies). */
(function () {
  "use strict";

  var NS = "http://www.w3.org/2000/svg";
  var MAX_SHAPES = 300;
  var MAX_POLY_POINTS = 200;
  var MIN_SIZE = 0.006;
  var MIN_VALID = 0.002;

  function t(key, fallback) {
    var dict = window.FN_I18N || {};
    return typeof dict[key] === "string" && dict[key] ? dict[key] : fallback;
  }

  function clamp01(v) {
    if (!isFinite(v)) return 0;
    return v < 0 ? 0 : v > 1 ? 1 : v;
  }

  function r6(v) {
    return Math.round(v * 1e6) / 1e6;
  }

  function clone(v) {
    return JSON.parse(JSON.stringify(v));
  }

  function newId() {
    if (window.crypto && typeof window.crypto.randomUUID === "function") {
      return window.crypto.randomUUID();
    }
    return "s-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 10);
  }

  function localValidateImage(file) {
    if (!file) return t("js_upload_failed", "Upload failed.");
    var allowed = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    var typeOk = file.type
      ? allowed.indexOf(file.type) !== -1
      : /\.(png|jpe?g|webp|gif)$/i.test(file.name || "");
    if (!typeOk) {
      return t("js_unsupported_image", "Unsupported image type. Use PNG, JPEG, WebP or GIF.");
    }
    if (file.size > 15 * 1024 * 1024) {
      return t("js_image_too_large", "Image is too large (max 15 MB).");
    }
    return "";
  }

  function localUpload(file) {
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

  function polygonArea(points) {
    var area = 0;
    for (var i = 0; i < points.length; i++) {
      var p = points[i];
      var q = points[(i + 1) % points.length];
      area += p[0] * q[1] - q[0] * p[1];
    }
    return area / 2;
  }

  function shapeBBox(shape) {
    if (shape.kind === "polygon") {
      var minX = Infinity;
      var minY = Infinity;
      var maxX = -Infinity;
      var maxY = -Infinity;
      shape.points.forEach(function (p) {
        if (p[0] < minX) minX = p[0];
        if (p[1] < minY) minY = p[1];
        if (p[0] > maxX) maxX = p[0];
        if (p[1] > maxY) maxY = p[1];
      });
      return { minX: minX, minY: minY, maxX: maxX, maxY: maxY };
    }
    return {
      minX: shape.x,
      minY: shape.y,
      maxX: shape.x + shape.w,
      maxY: shape.y + shape.h,
    };
  }

  function init() {
    var editor = document.getElementById("occlusion-editor");
    if (!editor) return;

    var stage = document.getElementById("occl-stage");
    var canvas = document.getElementById("occl-canvas");
    var img = document.getElementById("occl-image");
    var svg = document.getElementById("occl-svg");
    var imgIdInput = document.getElementById("occl-image-id");
    var shapesInput = document.getElementById("occl-shapes-json");
    var emptyBox = document.getElementById("occl-empty");
    var busy = document.getElementById("occl-busy");
    var errorEl = document.getElementById("occl-error");
    var replaceWrap = document.getElementById("occl-replace-wrap");
    var hintEl = document.getElementById("occl-hint");
    var listEl = document.getElementById("occl-shape-list");
    var countEl = document.getElementById("occl-shape-count");
    var fileEmpty = document.getElementById("occl-file");
    var fileReplace = document.getElementById("occl-replace-file");
    var form = editor.closest ? editor.closest("form") : null;

    if (!stage || !canvas || !img || !svg) return;

    var toolButtons = editor.querySelectorAll(".tool-btn[data-tool]");
    var undoBtn = editor.querySelector('.tool-btn[data-action="undo"]');
    var deleteBtn = editor.querySelector('.tool-btn[data-action="delete"]');
    var clearBtn = editor.querySelector('.tool-btn[data-action="clear"]');

    var state = {
      tool: "select",
      selectedId: null,
      shapes: [],
      undoStack: [],
      imageId: "",
      hasImage: false,
      polygonDraft: [],
      polygonCursor: null,
    };
    var drag = null;
    var draftShape = null;
    var uploading = false;

    /* ---------------- helpers ---------------- */

    function findShape(id) {
      if (!id) return null;
      for (var i = 0; i < state.shapes.length; i++) {
        if (state.shapes[i].id === id) return state.shapes[i];
      }
      return null;
    }

    function snapshot() {
      return { shapes: clone(state.shapes), selectedId: state.selectedId };
    }

    function pushUndoSnapshot(snap) {
      state.undoStack.push(snap || snapshot());
      if (state.undoStack.length > 80) state.undoStack.shift();
    }

    function hideError() {
      if (!errorEl) return;
      errorEl.textContent = "";
      errorEl.hidden = true;
    }

    function showError(message) {
      if (!errorEl) return;
      errorEl.textContent = message || "";
      errorEl.hidden = !message;
    }

    function sync() {
      if (imgIdInput) imgIdInput.value = state.imageId;
      if (shapesInput) shapesInput.value = JSON.stringify(state.shapes);
    }

    /* ---------------- SVG rendering ---------------- */

    function cx(v) {
      return (clamp01(v) * 1000).toFixed(2);
    }

    function shapeElement(shape, className) {
      var el;
      if (shape.kind === "polygon") {
        el = document.createElementNS(NS, "polygon");
        el.setAttribute(
          "points",
          shape.points
            .map(function (p) {
              return cx(p[0]) + "," + cx(p[1]);
            })
            .join(" ")
        );
      } else if (shape.kind === "ellipse") {
        el = document.createElementNS(NS, "ellipse");
        el.setAttribute("cx", cx(shape.x + shape.w / 2));
        el.setAttribute("cy", cx(shape.y + shape.h / 2));
        el.setAttribute("rx", cx(shape.w / 2));
        el.setAttribute("ry", cx(shape.h / 2));
      } else {
        el = document.createElementNS(NS, "rect");
        el.setAttribute("x", cx(shape.x));
        el.setAttribute("y", cx(shape.y));
        el.setAttribute("width", cx(shape.w));
        el.setAttribute("height", cx(shape.h));
      }
      el.setAttribute("class", className);
      el.setAttribute("vector-effect", "non-scaling-stroke");
      if (shape.id) el.setAttribute("data-id", shape.id);
      return el;
    }

    function renderSvg() {
      while (svg.firstChild) svg.removeChild(svg.firstChild);
      if (!state.hasImage) return;

      for (var i = 0; i < state.shapes.length; i++) {
        var shape = state.shapes[i];
        var cls =
          "occl-editor-shape" + (shape.id === state.selectedId ? " is-selected" : "");
        svg.appendChild(shapeElement(shape, cls));
      }

      if (draftShape) {
        svg.appendChild(shapeElement(draftShape, "occl-preview-shape"));
      }

      if (state.tool === "polygon" && state.polygonDraft.length > 0) {
        var linePts = state.polygonDraft.slice();
        if (state.polygonCursor) {
          linePts.push([state.polygonCursor.x, state.polygonCursor.y]);
        }
        if (linePts.length >= 2) {
          var poly = document.createElementNS(NS, "polyline");
          poly.setAttribute(
            "points",
            linePts
              .map(function (p) {
                return cx(p[0]) + "," + cx(p[1]);
              })
              .join(" ")
          );
          poly.setAttribute("class", "occl-draft-line");
          poly.setAttribute("vector-effect", "non-scaling-stroke");
          svg.appendChild(poly);
        }
        for (var j = 0; j < state.polygonDraft.length; j++) {
          var pt = state.polygonDraft[j];
          var dot = document.createElementNS(NS, "circle");
          dot.setAttribute("cx", cx(pt[0]));
          dot.setAttribute("cy", cx(pt[1]));
          dot.setAttribute("r", j === 0 ? "7" : "5");
          dot.setAttribute("class", "occl-vertex" + (j === 0 ? " is-first" : ""));
          dot.setAttribute("vector-effect", "non-scaling-stroke");
          svg.appendChild(dot);
        }
      }
    }

    /* ---------------- sidebar list ---------------- */

    function kindLabel(kind) {
      if (kind === "rect") return t("tool_rect", "Rectangle");
      if (kind === "ellipse") return t("tool_ellipse", "Ellipse");
      return t("tool_polygon", "Polygon");
    }

    function renderList() {
      if (countEl) countEl.textContent = String(state.shapes.length);
      if (!listEl) return;
      while (listEl.firstChild) listEl.removeChild(listEl.firstChild);

      if (!state.shapes.length) {
        var empty = document.createElement("li");
        empty.className = "shape-empty";
        empty.textContent = t("shapes_empty", "No shapes yet.");
        listEl.appendChild(empty);
        return;
      }

      state.shapes.forEach(function (shape, index) {
        var li = document.createElement("li");
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "shape-item" + (shape.id === state.selectedId ? " is-selected" : "");
        btn.setAttribute("data-shape-id", shape.id);
        btn.setAttribute(
          "aria-label",
          (index + 1) + " " + kindLabel(shape.kind) + (shape.id === state.selectedId ? " — " + t("js_selected_shape", "Selected shape") : "")
        );
        if (shape.id === state.selectedId) btn.setAttribute("aria-pressed", "true");

        var swatch = document.createElement("span");
        swatch.className = "shape-swatch";
        swatch.setAttribute("aria-hidden", "true");
        var text = document.createElement("span");
        text.className = "shape-item-kind";
        text.textContent = index + 1 + ". " + kindLabel(shape.kind);

        btn.appendChild(swatch);
        btn.appendChild(text);
        li.appendChild(btn);
        listEl.appendChild(li);
      });
    }

    if (listEl) {
      listEl.addEventListener("click", function (event) {
        var target = event.target && event.target.closest ? event.target.closest("[data-shape-id]") : null;
        if (!target) return;
        var id = target.getAttribute("data-shape-id");
        if (!id) return;
        state.selectedId = id;
        if (state.tool !== "select") {
          state.tool = "select";
          state.polygonDraft = [];
          state.polygonCursor = null;
        }
        hideError();
        renderAll();
      });
    }

    /* ---------------- toolbar / hints ---------------- */

    function updateControls() {
      for (var i = 0; i < toolButtons.length; i++) {
        var btn = toolButtons[i];
        btn.classList.toggle("is-active", btn.getAttribute("data-tool") === state.tool);
        btn.setAttribute("aria-pressed", btn.getAttribute("data-tool") === state.tool ? "true" : "false");
      }
      svg.setAttribute("data-tool", state.tool);
      if (undoBtn) undoBtn.disabled = state.undoStack.length === 0;
      if (deleteBtn) deleteBtn.disabled = !state.selectedId;
      if (clearBtn) clearBtn.disabled = state.shapes.length === 0;
    }

    function updateHint() {
      if (!hintEl) return;
      if (!state.hasImage) {
        hintEl.hidden = true;
        return;
      }
      hintEl.hidden = false;
      var text;
      if (state.tool === "rect") {
        text = t("hint_rect", "Drag on the image to draw a rectangle.");
      } else if (state.tool === "ellipse") {
        text = t("hint_ellipse", "Drag on the image to draw an ellipse.");
      } else if (state.tool === "polygon") {
        text = t(
          "hint_polygon",
          "Click to add points. Click the first point, double-click, or press Enter to finish. Esc cancels."
        );
      } else {
        text = t("hint_select", "Click a shape to select it. Drag to move it. Delete removes it.");
      }
      hintEl.textContent = text;
    }

    function renderAll() {
      renderSvg();
      renderList();
      updateControls();
      updateHint();
    }

    function setTool(tool) {
      if (tool !== "select" && tool !== "rect" && tool !== "ellipse" && tool !== "polygon") {
        return;
      }
      state.tool = tool;
      state.polygonDraft = [];
      state.polygonCursor = null;
      hideError();
      renderSvg();
      updateControls();
      updateHint();
    }

    for (var i = 0; i < toolButtons.length; i++) {
      (function (btn) {
        btn.addEventListener("click", function () {
          setTool(btn.getAttribute("data-tool"));
        });
      })(toolButtons[i]);
    }

    /* ---------------- shape operations ---------------- */

    function undo() {
      if (!state.undoStack.length) return;
      var snap = state.undoStack.pop();
      state.shapes = snap.shapes || [];
      state.selectedId = snap.selectedId && findShape(snap.selectedId) ? snap.selectedId : null;
      state.polygonDraft = [];
      state.polygonCursor = null;
      draftShape = null;
      drag = null;
      hideError();
      renderAll();
      sync();
    }

    function deleteSelected() {
      if (!state.selectedId) return;
      pushUndoSnapshot();
      state.shapes = state.shapes.filter(function (s) {
        return s.id !== state.selectedId;
      });
      state.selectedId = null;
      hideError();
      renderAll();
      sync();
    }

    function clearAll() {
      if (!state.shapes.length) return;
      if (!window.confirm(t("js_confirm_clear", "Remove all shapes?"))) return;
      pushUndoSnapshot();
      state.shapes = [];
      state.selectedId = null;
      state.polygonDraft = [];
      state.polygonCursor = null;
      draftShape = null;
      hideError();
      renderAll();
      sync();
    }

    if (undoBtn) undoBtn.addEventListener("click", undo);
    if (deleteBtn) deleteBtn.addEventListener("click", deleteSelected);
    if (clearBtn) clearBtn.addEventListener("click", clearAll);

    /* ---------------- pointer interaction ---------------- */

    function eventPoint(event) {
      var rect = svg.getBoundingClientRect();
      if (!rect.width || !rect.height) return null;
      return {
        x: clamp01((event.clientX - rect.left) / rect.width),
        y: clamp01((event.clientY - rect.top) / rect.height),
      };
    }

    function shapeIdFromEvent(event) {
      var el = event.target;
      while (el && el !== svg) {
        if (el.getAttribute) {
          var id = el.getAttribute("data-id");
          if (id) return id;
        }
        el = el.parentNode;
      }
      return null;
    }

    function pixelDistanceToFirst(event) {
      var rect = svg.getBoundingClientRect();
      if (!rect.width || !rect.height || !state.polygonDraft.length) return Infinity;
      var first = state.polygonDraft[0];
      var fx = rect.left + first[0] * rect.width;
      var fy = rect.top + first[1] * rect.height;
      var dx = event.clientX - fx;
      var dy = event.clientY - fy;
      return Math.sqrt(dx * dx + dy * dy);
    }

    function translateShape(shape, original, dx, dy) {
      if (shape.kind === "polygon") {
        shape.points = original.points.map(function (p) {
          return [r6(clamp01(p[0] + dx)), r6(clamp01(p[1] + dy))];
        });
      } else {
        shape.x = r6(clamp01(original.x + dx));
        shape.y = r6(clamp01(original.y + dy));
      }
    }

    svg.addEventListener("pointerdown", function (event) {
      if (!state.hasImage || event.button !== 0) return;
      if (state.tool === "polygon") return;
      var pt = eventPoint(event);
      if (!pt) return;
      event.preventDefault();

      if (state.tool === "select") {
        var id = shapeIdFromEvent(event);
        if (id) {
          var shape = findShape(id);
          state.selectedId = shape ? id : null;
          if (shape) {
            drag = {
              kind: "move",
              pointerId: event.pointerId,
              startX: pt.x,
              startY: pt.y,
              shapeId: id,
              original: clone(shape),
              bbox: shapeBBox(shape),
              snapshot: snapshot(),
              moved: false,
            };
            try {
              svg.setPointerCapture(event.pointerId);
            } catch (_) {}
          }
          hideError();
          renderAll();
        } else {
          state.selectedId = null;
          drag = null;
          hideError();
          renderAll();
        }
        return;
      }

      if (state.shapes.length >= MAX_SHAPES) {
        showError(t("js_too_many_shapes", "Too many shapes."));
        return;
      }
      drag = {
        kind: "draw",
        pointerId: event.pointerId,
        startX: pt.x,
        startY: pt.y,
        tool: state.tool,
      };
      draftShape = {
        id: newId(),
        kind: state.tool,
        x: pt.x,
        y: pt.y,
        w: 0,
        h: 0,
      };
      try {
        svg.setPointerCapture(event.pointerId);
      } catch (_) {}
      hideError();
      renderSvg();
    });

    svg.addEventListener("pointermove", function (event) {
      if (!state.hasImage) return;

      if (state.tool === "polygon" && state.polygonDraft.length > 0) {
        var cpt = eventPoint(event);
        if (cpt) {
          state.polygonCursor = cpt;
          renderSvg();
        }
        return;
      }

      if (!drag || drag.pointerId !== event.pointerId) return;
      var pt = eventPoint(event);
      if (!pt) return;

      if (drag.kind === "draw" && draftShape) {
        draftShape.x = Math.min(drag.startX, pt.x);
        draftShape.y = Math.min(drag.startY, pt.y);
        draftShape.w = Math.abs(pt.x - drag.startX);
        draftShape.h = Math.abs(pt.y - drag.startY);
        renderSvg();
        return;
      }

      if (drag.kind === "move") {
        var dx = pt.x - drag.startX;
        var dy = pt.y - drag.startY;
        var clampedDx = Math.max(-drag.bbox.minX, Math.min(1 - drag.bbox.maxX, dx));
        var clampedDy = Math.max(-drag.bbox.minY, Math.min(1 - drag.bbox.maxY, dy));
        if (
          !drag.moved &&
          (Math.abs(clampedDx) > 0.0005 || Math.abs(clampedDy) > 0.0005)
        ) {
          pushUndoSnapshot(drag.snapshot);
          drag.moved = true;
        }
        if (drag.moved) {
          var shape = findShape(drag.shapeId);
          if (shape) {
            translateShape(shape, drag.original, clampedDx, clampedDy);
            renderSvg();
            sync();
            updateControls();
          }
        }
      }
    });

    function endDrag(event) {
      if (!drag || drag.pointerId !== event.pointerId) return;
      var session = drag;
      drag = null;
      try {
        if (svg.hasPointerCapture && svg.hasPointerCapture(event.pointerId)) {
          svg.releasePointerCapture(event.pointerId);
        }
      } catch (_) {}

      if (session.kind === "draw") {
        var shape = draftShape;
        draftShape = null;
        if (shape && shape.w >= MIN_SIZE && shape.h >= MIN_SIZE) {
          shape.x = r6(clamp01(shape.x));
          shape.y = r6(clamp01(shape.y));
          shape.w = r6(Math.min(shape.w, 1 - shape.x));
          shape.h = r6(Math.min(shape.h, 1 - shape.y));
          if (
            shape.w > MIN_VALID &&
            shape.h > MIN_VALID &&
            shape.x + shape.w <= 1.000001 &&
            shape.y + shape.h <= 1.000001
          ) {
            pushUndoSnapshot();
            state.shapes.push(shape);
            state.selectedId = shape.id;
            hideError();
            sync();
          }
        }
        renderAll();
      } else {
        renderAll();
        sync();
      }
    }

    svg.addEventListener("pointerup", endDrag);
    svg.addEventListener("pointercancel", endDrag);

    /* ---------------- polygon tool ---------------- */

    function finishPolygon() {
      if (state.tool !== "polygon") return;
      var pts = state.polygonDraft.slice();
      state.polygonDraft = [];
      state.polygonCursor = null;

      var cleaned = [];
      pts.forEach(function (p) {
        var rounded = [r6(clamp01(p[0])), r6(clamp01(p[1]))];
        var prev = cleaned[cleaned.length - 1];
        if (
          !prev ||
          Math.abs(prev[0] - rounded[0]) > 1e-4 ||
          Math.abs(prev[1] - rounded[1]) > 1e-4
        ) {
          cleaned.push(rounded);
        }
      });
      if (cleaned.length > 1) {
        var first = cleaned[0];
        var last = cleaned[cleaned.length - 1];
        if (
          Math.abs(first[0] - last[0]) <= 1e-4 &&
          Math.abs(first[1] - last[1]) <= 1e-4
        ) {
          cleaned.pop();
        }
      }

      if (cleaned.length < 3 || Math.abs(polygonArea(cleaned)) <= 1e-4) {
        if (pts.length > 0) {
          showError(t("js_polygon_need_points", "A polygon needs at least 3 points."));
        }
        renderSvg();
        return;
      }
      if (state.shapes.length >= MAX_SHAPES) {
        showError(t("js_too_many_shapes", "Too many shapes."));
        renderSvg();
        return;
      }

      pushUndoSnapshot();
      var shape = { id: newId(), kind: "polygon", points: cleaned };
      state.shapes.push(shape);
      state.selectedId = shape.id;
      hideError();
      sync();
      renderAll();
    }

    svg.addEventListener("click", function (event) {
      if (!state.hasImage || state.tool !== "polygon" || event.button !== 0) return;
      if (event.detail > 1) return; // second click of a double-click is handled by dblclick
      var pt = eventPoint(event);
      if (!pt) return;
      if (state.polygonDraft.length >= 3 && pixelDistanceToFirst(event) <= 12) {
        finishPolygon();
        return;
      }
      if (state.polygonDraft.length >= MAX_POLY_POINTS) return;
      state.polygonDraft.push([r6(pt.x), r6(pt.y)]);
      state.polygonCursor = pt;
      hideError();
      renderSvg();
    });

    svg.addEventListener("dblclick", function (event) {
      if (!state.hasImage || state.tool !== "polygon") return;
      event.preventDefault();
      if (state.polygonDraft.length > 0) finishPolygon();
    });

    /* ---------------- keyboard ---------------- */

    document.addEventListener("keydown", function (event) {
      var target = event.target;
      var typing =
        target && target.closest
          ? !!target.closest('input, textarea, select, [contenteditable="true"]')
          : false;

      if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey) {
        var key = (event.key || "").toLowerCase();
        if (key === "z" && !typing) {
          event.preventDefault();
          undo();
        }
        return;
      }
      if (typing) return;

      if (event.key === "Escape") {
        if (state.polygonDraft.length || state.polygonCursor) {
          state.polygonDraft = [];
          state.polygonCursor = null;
          hideError();
          renderSvg();
          event.preventDefault();
        } else if (state.selectedId) {
          state.selectedId = null;
          renderAll();
        }
        return;
      }

      if (event.key === "Enter") {
        if (state.tool === "polygon" && state.polygonDraft.length > 0) {
          event.preventDefault();
          finishPolygon();
        }
        return;
      }

      if (event.key === "Backspace" || event.key === "Delete") {
        if (state.tool === "polygon" && state.polygonDraft.length > 0) {
          if (event.key === "Backspace") {
            event.preventDefault();
            state.polygonDraft.pop();
            if (!state.polygonDraft.length) state.polygonCursor = null;
            renderSvg();
          }
          return;
        }
        if (state.selectedId) {
          event.preventDefault();
          deleteSelected();
        }
      }
    });

    /* ---------------- image upload ---------------- */

    function setBusy(value) {
      uploading = value;
      if (busy) busy.hidden = !value;
      if (fileEmpty) fileEmpty.disabled = value;
      if (fileReplace) fileReplace.disabled = value;
    }

    function setImage(media) {
      state.imageId = media.id;
      state.hasImage = true;
      img.onload = function () {
        if (state.hasImage) renderAll();
      };
      img.src = media.url;
      if (canvas) canvas.hidden = false;
      if (emptyBox) emptyBox.hidden = true;
      if (replaceWrap) replaceWrap.hidden = false;
      stage.dataset.empty = "false";
      hideError();
      renderAll();
      sync();
    }

    function uploadFile(file) {
      if (!file || uploading) return;
      var Flash = window.FlashNote;
      var invalid =
        Flash && Flash.validateImage ? Flash.validateImage(file) : localValidateImage(file);
      if (invalid) {
        showError(invalid);
        return;
      }
      hideError();
      setBusy(true);
      var promise =
        Flash && Flash.uploadImage ? Flash.uploadImage(file) : localUpload(file);
      Promise.resolve(promise).then(
        function (media) {
          setBusy(false);
          setImage(media);
        },
        function (err) {
          setBusy(false);
          showError(
            err && err.message ? err.message : t("js_upload_failed", "Upload failed.")
          );
        }
      );
    }

    function wireFileInput(input) {
      if (!input) return;
      input.addEventListener("change", function () {
        var file = input.files && input.files[0];
        input.value = "";
        if (file) uploadFile(file);
      });
    }
    wireFileInput(fileEmpty);
    wireFileInput(fileReplace);

    ["dragenter", "dragover"].forEach(function (name) {
      stage.addEventListener(name, function (event) {
        if (!event.dataTransfer) return;
        var types = event.dataTransfer.types || [];
        var hasFiles = false;
        for (var k = 0; k < types.length; k++) {
          if (types[k] === "Files") {
            hasFiles = true;
            break;
          }
        }
        if (!hasFiles) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
        stage.classList.add("is-dragover");
      });
    });

    stage.addEventListener("dragleave", function (event) {
      if (event.relatedTarget && stage.contains(event.relatedTarget)) return;
      stage.classList.remove("is-dragover");
    });

    stage.addEventListener("drop", function (event) {
      if (!event.dataTransfer) return;
      event.preventDefault();
      stage.classList.remove("is-dragover");
      var files = event.dataTransfer.files;
      if (files && files.length) uploadFile(files[0]);
    });

    /* ---------------- initial state ---------------- */

    function normalizeShapes(raw) {
      var result = [];
      var seen = {};
      if (!Array.isArray(raw)) return result;
      raw.forEach(function (item) {
        if (!item || typeof item !== "object") return;
        var kind = item.kind;
        var id = typeof item.id === "string" && item.id ? item.id : newId();
        while (seen[id]) id = newId();
        var shape = null;

        if (kind === "rect" || kind === "ellipse") {
          var x = Number(item.x);
          var y = Number(item.y);
          var w = Number(item.w);
          var h = Number(item.h);
          if (!isFinite(x) || !isFinite(y) || !isFinite(w) || !isFinite(h)) return;
          x = r6(clamp01(x));
          y = r6(clamp01(y));
          w = r6(Math.min(clamp01(w), 1 - x));
          h = r6(Math.min(clamp01(h), 1 - y));
          if (w <= MIN_VALID || h <= MIN_VALID) return;
          shape = { id: id, kind: kind, x: x, y: y, w: w, h: h };
        } else if (kind === "polygon") {
          if (!Array.isArray(item.points)) return;
          var pts = [];
          item.points.forEach(function (p) {
            if (!Array.isArray(p) || p.length < 2) return;
            var px = Number(p[0]);
            var py = Number(p[1]);
            if (!isFinite(px) || !isFinite(py)) return;
            pts.push([r6(clamp01(px)), r6(clamp01(py))]);
          });
          if (pts.length < 3) return;
          shape = { id: id, kind: "polygon", points: pts };
        }
        if (shape) {
          seen[id] = true;
          result.push(shape);
        }
      });
      return result;
    }

    var rawShapes = [];
    if (shapesInput && shapesInput.value) {
      try {
        var parsed = JSON.parse(shapesInput.value);
        if (Array.isArray(parsed)) rawShapes = parsed;
      } catch (_) {}
    }
    state.shapes = normalizeShapes(rawShapes);

    state.hasImage = !!(img.getAttribute("src") && stage.dataset.empty !== "true");
    if (state.hasImage) {
      state.imageId = imgIdInput ? imgIdInput.value || "" : "";
      if (canvas) canvas.hidden = false;
      if (emptyBox) emptyBox.hidden = true;
      if (replaceWrap) replaceWrap.hidden = false;
      img.onload = function () {
        if (state.hasImage) renderAll();
      };
    } else {
      state.imageId = "";
      if (canvas) canvas.hidden = true;
      if (emptyBox) emptyBox.hidden = false;
      if (replaceWrap) replaceWrap.hidden = true;
    }

    if (form) {
      form.addEventListener("submit", function () {
        sync();
      });
    }

    hideError();
    renderAll();
    sync();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
