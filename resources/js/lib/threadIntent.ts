import type { ObjectDirective } from 'vue';
import type { SessionRecord } from '../types';
import { prefetchTab } from './prefetch';

// Ignore incidental movement across rows and clicks that have already
// started the authoritative subscription. Use the existing prefetch budget.
type Row = HTMLElement & { intentSession?: SessionRecord | undefined; stopIntent?: () => void };
export const vThreadIntent: ObjectDirective<Row, SessionRecord | undefined> = {
  mounted(el, binding) {
    el.intentSession = binding.value;
    let timer: ReturnType<typeof setTimeout>;
    const cancel = () => clearTimeout(timer);
    const arm = (event: Event) => {
      if (event instanceof PointerEvent && event.pointerType === 'touch') return;
      if (event.type === 'focus' && !el.matches(':focus-visible')) return;
      cancel();
      const session = el.intentSession;
      if (!session || session.exitedAt || !session.processId || session.processId.includes(':')) return;
      timer = setTimeout(() => {
        if (el.intentSession?.id === session.id && el.getAttribute('aria-current') !== 'page') prefetchTab(session);
      }, 100);
    };
    const controller = new AbortController();
    const options = { signal: controller.signal };
    for (const type of ['pointerenter', 'focus']) el.addEventListener(type, arm, options);
    for (const type of ['pointerleave', 'pointerdown', 'blur', 'click']) el.addEventListener(type, cancel, options);
    el.stopIntent = () => { cancel(); controller.abort(); };
  },
  updated(el, binding) { el.intentSession = binding.value; },
  beforeUnmount(el) { el.stopIntent?.(); },
};
