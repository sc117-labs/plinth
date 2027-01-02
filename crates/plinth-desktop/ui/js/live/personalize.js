// The Personalize sheet body: the Live appearance choice (small visual previews, labels only) and
// the Live custom prompt picker that used to sit in Live settings. The Pi prompt picker stays on
// the chat page; the prompt library and its editor dialog are shared through prompts.js.
import { esc } from '../util.js';
import { t } from '../i18n.js';
import { promptPickerHtml } from '../prompts.js';
import { avatarChoiceHtml, readAvatarChoice } from './avatar-choice.js';

export function personalizeBodyHtml(choice = readAvatarChoice()) {
  return `
    <section class="live-sheet-section" id="live-appearance-section" aria-labelledby="live-appearance-t">
      <div class="live-label-row"><h3 class="t-item" id="live-appearance-t">${esc(t('live.appearance_title'))}</h3></div>
      <div class="live-avatar-setting" id="live-avatar-choice">${avatarChoiceHtml(choice)}</div>
      <label class="switch live-pet-switch"><input type="checkbox" id="live-pet-switch" data-live-pet-switch><span class="track"></span><span>${esc(t('live.pet_toggle'))}</span></label>
    </section>
    <section class="live-sheet-section" id="live-prompt-section" aria-labelledby="live-prompt-t">
      <div class="live-label-row"><h3 class="t-item" id="live-prompt-t">${esc(t('live.prompt_title'))}</h3></div>
      <div id="live-prompt-box">${promptPickerHtml('live')}</div>
    </section>`;
}
