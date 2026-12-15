/** Applies an animation class and removes it after its finite CSS animations finish or are canceled. */
export async function animateWithClass(el: Element, className: string): Promise<void> {
  // Observe pending class removal before reusing the same animation name;
  // otherwise an immediate show/hide can reuse the completed CSSAnimation.
  el.getAnimations();
  el.classList.add(className);
  // Popup activation is reactive: let its display styles render before sampling.
  // Native completion also settles animations canceled before animationstart, unlike DOM events.
  await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
  const animations = el
    .getAnimations()
    .filter(
      (animation) =>
        animation instanceof CSSAnimation &&
        animation.effect?.getComputedTiming().endTime !== Infinity,
    );
  await Promise.allSettled(animations.map((animation) => animation.finished));
  el.classList.remove(className);
}
