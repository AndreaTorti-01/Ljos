// Before/after split: the range input drives --x on the frame.
const frame = document.querySelector('#compare .frame');
const range = frame.querySelector('input');
const set = (v) => frame.style.setProperty('--x', v + '%');
range.addEventListener('input', () => set(range.value));

// Pointer drags anywhere on the photo, not only on the thumb.
frame.addEventListener('pointerdown', (e) => {
  const move = (ev) => {
    const r = frame.getBoundingClientRect();
    const v = Math.min(100, Math.max(0, ((ev.clientX - r.left) / r.width) * 100));
    range.value = v;
    set(v);
  };
  move(e);
  frame.setPointerCapture(e.pointerId);
  frame.addEventListener('pointermove', move);
  frame.addEventListener('pointerup', () => frame.removeEventListener('pointermove', move), { once: true });
});
