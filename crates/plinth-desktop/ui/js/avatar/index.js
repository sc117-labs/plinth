// The self-contained 117 pixel avatar module: state in, pixels out, plus the canvas renderer.
export {
  CELL_W, CELL_H, BASELINE, COLS, ROWS, FRAMES, MOUTH_PALETTE, DERIVED_FRAMES, ALL_FRAMES, hasFrame,
  resolveFrame, cssColor, SHEET_URL, SPRITE_JSON_URL,
} from './sheet.js';
export {
  ART_LEFT, ART_TOP, ART_W, ART_H, PLATFORM, RIPPLE, rippleShape, rippleFrameIndex,
  platformPixels, ripplePixels, PLATFORM_PIXELS, RIPPLE_FRAME_PIXELS, swayCurlPixels, rgba,
} from './floor.js';
export {
  AVATAR_MODES, LONG_IDLE_MS, TIMING, SPEAK_LEVEL, LISTEN_LEVEL, STATIC_FRAMES, idleFrame, blinkFrame, avatarPose,
  fitScale, layoutCanvas, snapCssOffset, avatarLoopActive,
} from './avatar.js';
export { createAvatarRenderer } from './render.js';
export { TRANSIENT_MS, toolAvatarMode, liveAvatarBaseMode, liveAvatarInput } from './live-state.js';
