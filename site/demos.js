/* Progressive enhancement: the complete recording is readable without JavaScript. */
(() => {
  document.querySelectorAll('video[data-default-volume]').forEach(video => {
    // Set once; leave later volume changes to the viewer. The audio is also mixed quietly.
    video.volume = Number(video.dataset.defaultVolume);
  });
  document.querySelectorAll('[data-replay]').forEach(replay => {
    const steps = [...replay.querySelectorAll('.replay-step')];
    const controls = replay.querySelector('.replay-controls');
    const back = controls.querySelector('[data-back]');
    const next = controls.querySelector('[data-next]');
    const play = controls.querySelector('[data-play]');
    const position = controls.querySelector('[data-position]');
    let current = 0;
    let timer;
    function pause() {
      window.clearTimeout(timer);
      timer = undefined;
      play.textContent = current === steps.length - 1 ? 'Replay' : 'Play';
    }
    function show() {
      steps.forEach((step, index) => { step.hidden = index !== current; });
      position.textContent = `${current + 1} / ${steps.length} · ${steps[current].querySelector('.replay-actor').textContent}`;
      back.disabled = current === 0;
      next.disabled = current === steps.length - 1;
    }
    function advance() {
      timer = window.setTimeout(() => {
        current += 1;
        show();
        if (current === steps.length - 1) pause();
        else advance();
      }, 7000);
    }
    back.addEventListener('click', () => { current = Math.max(0, current - 1); pause(); show(); });
    next.addEventListener('click', () => { current = Math.min(steps.length - 1, current + 1); pause(); show(); });
    play.addEventListener('click', () => {
      if (timer) { pause(); return; }
      if (current === steps.length - 1) current = 0;
      show();
      play.textContent = 'Pause';
      advance();
    });
    document.addEventListener('visibilitychange', () => { if (document.hidden) pause(); });
    controls.hidden = false;
    replay.classList.add('replay-ready');
    show();
  });
})();
