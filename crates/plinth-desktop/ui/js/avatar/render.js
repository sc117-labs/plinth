// Browser renderer for the 117 pixel avatar: loads the committed 1x sheet once, composes the
// derived mouth frames and the swaying top curl, then paints the pixel floor (platform and
// stepped ripple), her sprite and whole-device-pixel scale into the canvas. The canvas is never
// resampled: backing size is ART_W*scale by ART_H*scale, CSS size is backing divided by dpr,
// smoothing is off and image-rendering is pixelated.

import { CELL_W, CELL_H, SHEET_URL, resolveFrame, cssColor } from './sheet.js';
import { avatarPose, layoutCanvas } from './avatar.js';
import {
  ART_LEFT, ART_TOP, ART_W, ART_H, PLATFORM, RIPPLE,
  PLATFORM_PIXELS, RIPPLE_FRAME_PIXELS, swayCurlPixels, rgba,
} from './floor.js';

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
  let lastOptions = {};
  let lastKey = '';
  let lastResult = null;
  const frameCache = new Map();

  canvas.style.imageRendering = 'pixelated';

  function frameCanvas(frameName, sway = 0) {
    const key = `${frameName}|${Math.trunc(Number(sway) || 0)}`;
    const cached = frameCache.get(key);
    if (cached) return cached;
    const resolved = resolveFrame(frameName);
    const base = canvas.ownerDocument?.createElement?.('canvas') || document.createElement('canvas');
    base.width = CELL_W;
    base.height = CELL_H;
    const bx = base.getContext('2d');
    bx.imageSmoothingEnabled = false;
    bx.clearRect(0, 0, CELL_W, CELL_H);
    bx.drawImage(image, resolved.base[0] * CELL_W, resolved.base[1] * CELL_H, CELL_W, CELL_H, 0, 0, CELL_W, CELL_H);
    if (resolved.overlay) {
      for (const pixel of resolved.overlay) {
        bx.fillStyle = cssColor(pixel.rgba);
        bx.fillRect(pixel.x, pixel.y, 1, 1);
      }
    }
    if (sway) {
      const img = bx.getImageData(0, 0, CELL_W, CELL_H);
      img.data.set(swayCurlPixels(img.data, CELL_W, CELL_H, sway));
      bx.putImageData(img, 0, 0);
    }
    frameCache.set(key, base);
    return base;
  }

  function fillArtPixels(ctx, pixels, scale, color) {
    if (!pixels.length) return;
    ctx.fillStyle = color;
    for (const p of pixels) {
      ctx.fillRect((p.x - ART_LEFT) * scale, (p.y - ART_TOP) * scale, scale, scale);
    }
  }

  function paintFloor(ctx, pose, scale, lightBackground) {
    // The platform stays under her feet in every state, including idle and reduced motion.
    fillArtPixels(ctx, PLATFORM_PIXELS.fill, scale, rgba(PLATFORM.fill, PLATFORM.fill[3]));
    fillArtPixels(ctx, PLATFORM_PIXELS.rim, scale, rgba(PLATFORM.rim, PLATFORM.rim[3]));
    const strength = Math.max(0, Math.min(1, Number(pose.rippleStrength) || 0));
    if (!(strength > 0) || !Array.isArray(pose.ripple)) return;
    const color = lightBackground ? RIPPLE.lightColor : RIPPLE.color;
    for (const index of pose.ripple) {
      const i = Math.max(0, Math.min(RIPPLE.frames - 1, Math.trunc(Number(index) || 0)));
      if (i !== Number(index)) continue;
      const alpha = ((255 - RIPPLE.alphaStep * i) / 255) * strength;
      if (!(alpha > 0)) continue;
      fillArtPixels(ctx, RIPPLE_FRAME_PIXELS[i], scale, rgba(color, alpha));
    }
  }

  function paint(pose, layout, options = {}) {
    if (canvas.width !== layout.width || canvas.height !== layout.height) {
      canvas.width = layout.width;
      canvas.height = layout.height;
    }
    canvas.style.width = `${layout.cssWidth}px`;
    canvas.style.height = `${layout.cssHeight}px`;
    const key = [
      pose.frame, pose.dx, pose.dy, pose.sway, pose.still ? 1 : 0,
      (pose.ripple || []).join(','), Number(pose.rippleStrength || 0).toFixed(3),
      options.lightBackground ? 'light' : 'dark',
      layout.scale, layout.dpr, layout.width, layout.height,
    ].join('|');
    if (key !== lastKey) {
      const ctx = canvas.getContext('2d');
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.imageSmoothingEnabled = false;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      const scale = layout.scale;
      paintFloor(ctx, pose, scale, !!options.lightBackground);
      const cell = frameCanvas(pose.frame, pose.sway || 0);
      const dx = -ART_LEFT * scale;
      const dy = (-ART_TOP + (Number(pose.dy) || 0)) * scale;
      ctx.drawImage(cell, 0, 0, CELL_W, CELL_H, dx, dy, CELL_W * scale, CELL_H * scale);
      lastKey = key;
    }
    canvas.dataset.frame = pose.frame;
    canvas.dataset.dx = String(pose.dx);
    canvas.dataset.dy = String(pose.dy);
    canvas.dataset.sway = String(pose.sway || 0);
    canvas.dataset.ripple = (pose.ripple || []).join(',');
    canvas.dataset.rippleStrength = Number(pose.rippleStrength || 0).toFixed(3);
    canvas.dataset.scale = String(layout.scale);
    canvas.dataset.dpr = String(layout.dpr);
    canvas.dataset.backing = `${canvas.width}x${canvas.height}`;
  }

  function drawLoaded() {
    if (!loaded || !lastState) return;
    const pose = avatarPose({ ...lastState, seed: lastState.seed ?? seed });
    const box = lastBox || { width: 0, height: 0 };
    const layout = layoutCanvas(box.width, box.height, globalThis.devicePixelRatio || 1);
    paint(pose, layout, lastOptions);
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
        frameCache.clear();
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
    draw(state = {}, box = null, options = {}) {
      lastState = { ...state };
      lastOptions = { ...options };
      lastBox = box ? { width: box.width, height: box.height } : lastBox;
      if (!imagePromise) load();
      if (!loaded) return { pose: avatarPose({ ...lastState, seed: lastState.seed ?? seed }), layout: null, drawn: false };
      drawLoaded();
      return lastResult;
    },
    /** Paint an explicit frame (for the demo's enlarged frame previews). */
    drawFrame(frameName, box, options = {}) {
      if (!imagePromise) load();
      const layout = layoutCanvas(box.width, box.height, globalThis.devicePixelRatio || 1);
      if (!loaded) return { layout, drawn: false };
      const pose = avatarPose({ mode: frameName, t: 0, level: 0, reducedMotion: true, seed });
      const preview = { ...pose, frame: frameName, dx: 0, dy: 0, sway: 0, ripple: [], rippleStrength: 0, still: true };
      paint(preview, layout, options);
      canvas.dataset.still = 'true';
      lastResult = { pose: preview, layout, drawn: true };
      return lastResult;
    },
    /** True when a pose/layout is already painted. */
    isReady: () => loaded && lastResult?.drawn === true,
  };
}
