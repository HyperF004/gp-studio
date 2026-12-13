// Note audio for the GP Studio player.
//
// The transport in player.rs is deliberately silent: it is a follow-along clock.
// This file adds a small polyphonic WebAudio instrument on top of the same
// STOPS table. It does not use samples or Guitar Pro RSE; each note is a short
// filtered string-like pluck. The metronome remains a separate bus.
(() => {
  'use strict';

  if (typeof STOPS === 'undefined' || typeof ensureAudio !== 'function') return;

  const metro = document.getElementById('metro');
  const vol = document.getElementById('vol');
  if (!metro || !vol) return;

  // Add the sound switch next to the metronome switch.
  let sound = document.getElementById('sound');
  if (!sound) {
    const label = document.createElement('label');
    label.title = '用 WebAudio 合成乐谱音符；不加载采样';
    sound = document.createElement('input');
    sound.type = 'checkbox';
    sound.id = 'sound';
    sound.checked = true;
    label.append(sound, document.createTextNode(' 声音'));
    metro.parentElement.insertAdjacentElement('afterend', label);
  }
  try {
    const saved = localStorage.getItem('gp-player:sound');
    if (saved === '0') sound.checked = false;
  } catch (e) {}

  vol.title = '声音与节拍器音量';

  let master = null;
  let compressor = null;
  let lastSpeed = 1;
  let lastT = -1;
  let next = 0;
  let wasPlaying = false;
  const live = new Set();

  function ctx() {
    const c = ensureAudio();
    if (!c) return null;
    if (!master) {
      master = c.createGain();
      compressor = c.createDynamicsCompressor();
      compressor.threshold.value = -18;
      compressor.knee.value = 18;
      compressor.ratio.value = 3;
      master.connect(compressor);
      compressor.connect(c.destination);
    }
    const level = parseInt(vol.value, 10) / 100;
    master.gain.value = 0.52 * (isFinite(level) ? level : 0.55);
    return c;
  }

  function stopAll() {
    for (const node of live) {
      try { node.stop(); } catch (e) {}
    }
    live.clear();
  }

  function track(node) {
    live.add(node);
    if (node.addEventListener) node.addEventListener('ended', () => live.delete(node));
  }

  function pluck(c, midi, at, dur) {
    const freq = 440 * Math.pow(2, (midi - 69) / 12);
    if (!isFinite(freq) || freq < 25 || freq > 5000) return;

    const filter = c.createBiquadFilter();
    filter.type = 'lowpass';
    filter.frequency.setValueAtTime(3200, at);
    filter.frequency.setTargetAtTime(900, at + 0.04, 0.25);
    filter.Q.value = 0.9;

    const gain = c.createGain();
    const peak = 0.24;
    const release = Math.min(2.8, Math.max(0.16, dur + 0.25));
    gain.gain.setValueAtTime(0.0001, at);
    gain.gain.exponentialRampToValueAtTime(peak, at + 0.006);
    gain.gain.exponentialRampToValueAtTime(0.0001, at + release);

    const body = c.createOscillator();
    body.type = 'triangle';
    body.frequency.setValueAtTime(freq, at);

    const edge = c.createOscillator();
    edge.type = 'sawtooth';
    edge.frequency.setValueAtTime(freq, at);
    edge.detune.setValueAtTime(4, at);
    const edgeGain = c.createGain();
    edgeGain.gain.value = 0.16;

    body.connect(gain);
    edge.connect(edgeGain);
    edgeGain.connect(gain);
    gain.connect(filter);
    filter.connect(master);

    const end = at + release + 0.02;
    body.start(at);
    edge.start(at);
    body.stop(end);
    edge.stop(end);
    track(body);
    track(edge);
  }

  function lowerBound(t) {
    let lo = 0, hi = STOPS.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (STOPS[mid].t < t - 0.001) lo = mid + 1; else hi = mid;
    }
    return lo;
  }

  function resetAt(t) {
    stopAll();
    next = lowerBound(Math.max(0, t));
    lastT = t;
  }

  function schedule() {
    if (!sound.checked) {
      if (wasPlaying) stopAll();
      wasPlaying = false;
      return;
    }
    if (!playing) {
      if (wasPlaying) stopAll();
      wasPlaying = false;
      return;
    }

    // A pause/play or a seek changes the transport discontinuously. Rebuild the
    // cursor rather than letting old queued notes leak into the new position.
    if (Math.abs(t - lastT) > 0.35 || Math.abs(speed - lastSpeed) > 1e-9) {
      resetAt(t);
      lastSpeed = speed;
    }
    wasPlaying = true;
    lastT = t;

    const c = ctx();
    if (!c || c.state !== 'running') return;

    const horizon = t + 0.28 * Math.max(speed, 0.1);
    while (next < STOPS.length && STOPS[next].t <= horizon) {
      const stop = STOPS[next++];
      if (stop.rest || !stop.p || !stop.p.length) continue;
      const lead = Math.max(0, (stop.t - t) / Math.max(speed, 0.1)) + 0.008;
      const dur = Math.max(0.12, (stop.d || 0.2) / Math.max(speed, 0.1));
      for (const midi of stop.p) pluck(c, midi, c.currentTime + lead, dur);
    }
  }

  function resetTransport() {
    if (typeof t === 'number') resetAt(t);
  }

  sound.addEventListener('change', () => {
    try { localStorage.setItem('gp-player:sound', sound.checked ? '1' : '0'); } catch (e) {}
    resetTransport();
    if (sound.checked) ctx();
  });

  vol.addEventListener('input', () => {
    if (master) {
      const level = parseInt(vol.value, 10) / 100;
      master.gain.value = 0.52 * (isFinite(level) ? level : 0.55);
    }
  });

  // The first call must happen inside the user gesture; otherwise the browser
  // leaves the AudioContext suspended and the score remains silent.
  const playButton = document.getElementById('play');
  if (playButton) {
    playButton.addEventListener('click', () => {
      if (sound.checked) ctx();
    }, true);
  }
  document.addEventListener('keydown', (ev) => {
    if (ev.code === 'Space' && sound.checked) ctx();
  }, true);

  setInterval(schedule, 25);
  window.__noteSound = {
    get live() { return live.size; },
    get next() { return next; },
    get enabled() { return sound.checked; },
    reset: resetTransport,
  };
})();
