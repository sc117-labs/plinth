// Browser renderer for the 117 pixel avatar: loads the committed 1x sheet once and paints the frame
// chosen by avatarPose into a canvas sized in whole device pixels. The canvas is never resampled:
// backing size is 72*scale by 88*scale, CSS size is backing divided by devicePixelRatio, smoothing is
// off and image-rendering is pixelated.

import { CELL_W, CELL_H, SHEET_URL, resolveFrame, cssColor } from './sheet.js';
import { avatarPose, layoutCanvas } from './avatar.js';

/**
 * @param {object} opts
 * @param {HTMLCanvasElement} opts.canvas
 * @param {number} [opts.seed]
 */
export function createAvatarRenderer({ canvas, seed = 117 } = {}) {
  if (!canvas) throw new TypeError('createAvatarRenderer needs a canvas');
  let image = null;
  let loaded = false;
  let imagePromise = null;
  let lastState = null;
  let lastBox = null;
  let lastKey = '';
  let lastResult = null;

  canvas.style.imageRendering = 'pixelated';

  function paint(frameName, dx, dy, layout) {
    if (canvas.width !== layout.width || canvas.height !== layout.height) {
      canvas.width = layout.width;
      canvas.height = layout.height;
    }
    canvas.style.width = `${layout.cssWidth}px`;
    canvas.style.height = `${layout.cssHeight}px`;
    const key = `${frameName}|${dx}|${dy}|${layout.scale}|${layout.dpr}|${layout.cssWidth.toFixed(4)}x${layout.cssHeight.toFixed(4)}`;
    if (key !== lastKey) {
      const ctx = canvas.getContext('2d');
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.imageSmoothingEnabled = false;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      const resolved = resolveFrame(frameName);
      const [col, row] = resolved.base;
      const sx = col * CELL_W;
      const sy = row * CELL_H;
      const ox = dx * layout.scale;
      const oy = dy * layout.scale;
      ctx.drawImage(image, sx, sy, CELL_W, CELL_H, ox, oy, CELL_W * layout.scale, CELL_H * layout.scale);
      if (resolved.overlay) {
        for (const pixel of resolved.overlay) {
          ctx.fillStyle = cssColor(pixel.rgba);
          ctx.fillRect((dx + pixel.x) * layout.scale, (dy + pixel.y) * layout.scale, layout.scale, layout.scale);
        }
      }
      lastKey = key;
    }
    canvas.dataset.frame = frameName;
    canvas.dataset.dx = String(dx);
    canvas.dataset.dy = String(dy);
    canvas.dataset.scale = String(layout.scale);
    canvas.dataset.dpr = String(layout.dpr);
    canvas.dataset.backing = `${canvas.width}x${canvas.height}`;
  }

  function drawLoaded() {
    if (!loaded || !lastState) return;
    const pose = avatarPose({ ...lastState, seed: lastState.seed ?? seed });
    const box = lastBox || { width: 0, height: 0 };
    const layout = layoutCanvas(box.width, box.height, globalThis.devicePixelRatio || 1);
    paint(pose.frame, pose.dx, pose.dy, layout);
    canvas.dataset.still = pose.still ? 'true' : 'false';
    lastResult = { pose, layout, drawn: true };
  }

  function load() {
    if (imagePromise) return imagePromise;
    image = new Image();
    image.decoding = 'async';
    imagePromise = new Promise((resolve, reject) => {
      image.onload = () => {
        loaded = true;
        drawLoaded();
        resolve(image);
      };
      image.onerror = () => reject(new Error(`could not load avatar sheet: ${SHEET_URL}`));
      image.src = SHEET_URL;
    });
    imagePromise.catch(() => {});
    return imagePromise;
  }

  return {
    load,
    isLoaded: () => loaded,
    /** Draw one state; `box` is the available CSS size (width/height). Returns pose/layout/drawn. */
    draw(state = {}, box = null) {
      lastState = { ...state };
      lastBox = box ? { width: box.width, height: box.height } : lastBox;
      if (!imagePromise) load();
      if (!loaded) return { pose: avatarPose({ ...lastState, seed: lastState.seed ?? seed }), layout: null, drawn: false };
      drawLoaded();
      return lastResult;
    },
    /** Paint an explicit frame (for the demo's enlarged frame previews). */
    drawFrame(frameName, box) {
      if (!imagePromise) load();
      const layout = layoutCanvas(box.width, box.height, globalThis.devicePixelRatio || 1);
      if (!loaded) return { layout, drawn: false };
      paint(frameName, 0, 0, layout);
      canvas.dataset.still = 'true';
      return { layout, drawn: true };
    },
    /** True when a pose/layout is already painted. */
    isReady: () => loaded && lastResult?.drawn === true,
  };
}
