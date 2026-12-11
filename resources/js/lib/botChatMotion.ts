// Motion for the bot chat, on the app's curve. Everything is skipped when the
// system asks for reduced motion.
import { reducedMotion } from './composerFlip';

export const CHAT_EASE = 'cubic-bezier(0.32, 0.72, 0, 1)';

// A new bubble rises from its sender's side and settles.
export function riseIn(element: Element, done: () => void): void {
  const row = element as HTMLElement;
  const bubble = row.querySelector<HTMLElement>('[data-bubble]');
  if (reducedMotion() || !bubble || row.dataset.fresh === undefined) return done();
  bubble.style.transformOrigin = row.dataset.side === 'end' ? '100% 100%' : '0% 100%';
  const animation = bubble.animate(
    [{ opacity: 0, transform: 'translateY(10px) scale(0.96)' }, { opacity: 1, transform: 'none' }],
    { duration: 320, easing: CHAT_EASE }
  );
  animation.onfinish = animation.oncancel = () => done();
}

// Grows a textarea with its text up to its max-height, easing between
// heights instead of jumping a line at a time.
export function fitTextarea(element: HTMLTextAreaElement): void {
  const from = element.getBoundingClientRect().height;
  element.style.transition = 'none';
  element.style.height = 'auto';
  const to = Math.min(element.scrollHeight, parseFloat(getComputedStyle(element).maxHeight) || Infinity);
  if (Math.abs(to - from) < 1 || reducedMotion() || !from) {
    element.style.height = `${to}px`;
    return;
  }
  element.style.height = `${from}px`;
  void element.offsetHeight;
  element.style.transition = `height 180ms ${CHAT_EASE}`;
  element.style.height = `${to}px`;
}

export interface BottomFollower {
  // Eases back to the end if the reader is there.
  follow(): void;
  // Straight to the end, for a freshly loaded chat.
  snap(): void;
  // Back to the end on purpose, after sending or from the pill.
  toBottom(): void;
  pinned(): boolean;
  dispose(): void;
}

// Keeps a feed at its end while it grows, easing there instead of jumping,
// and lets go as soon as the reader scrolls up. Tells `onPinned` when the
// reader leaves or returns to the end.
export function followBottom(feed: HTMLElement, onPinned: (pinned: boolean) => void): BottomFollower {
  let pinned = true;
  let frame = 0;
  let ours = -1;
  const target = () => feed.scrollHeight - feed.clientHeight;
  const set = (value: boolean) => { if (pinned !== value) onPinned((pinned = value)); };
  const stop = () => { if (frame) cancelAnimationFrame(frame); frame = 0; };
  const step = () => {
    frame = 0;
    if (!pinned) return;
    const gap = target() - feed.scrollTop;
    if (Math.abs(gap) < 1 || reducedMotion()) {
      feed.scrollTop = ours = target();
      return;
    }
    feed.scrollTop = ours = feed.scrollTop + gap * 0.16 + Math.sign(gap) * 0.5;
    frame = requestAnimationFrame(step);
  };
  const follow = () => { if (pinned && !frame) frame = requestAnimationFrame(step); };
  const onScroll = () => {
    // Our own steps aren't the reader moving.
    if (Math.abs(feed.scrollTop - ours) < 1.5) return;
    ours = -1;
    set(target() - feed.scrollTop < 48);
  };
  // Scrolling up takes over at once, even halfway through easing down.
  const onWheel = (event: WheelEvent) => {
    if (event.deltaY >= 0) return;
    ours = -1;
    stop();
    set(false);
  };
  const onTouch = () => { ours = -1; stop(); };
  const observer = new ResizeObserver(follow);
  observer.observe(feed);
  if (feed.firstElementChild) observer.observe(feed.firstElementChild);
  feed.style.overflowAnchor = 'none';
  feed.addEventListener('scroll', onScroll, { passive: true });
  feed.addEventListener('wheel', onWheel, { passive: true });
  feed.addEventListener('touchmove', onTouch, { passive: true });
  return {
    follow,
    snap() { stop(); set(true); feed.scrollTop = ours = target(); },
    toBottom() { set(true); follow(); },
    pinned: () => pinned,
    dispose() {
      stop();
      observer.disconnect();
      feed.removeEventListener('scroll', onScroll);
      feed.removeEventListener('wheel', onWheel);
      feed.removeEventListener('touchmove', onTouch);
    }
  };
}
