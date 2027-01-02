'use strict';
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const still = matchMedia('(prefers-reduced-motion: reduce)');
document.documentElement.classList.add('js');

addEventListener('scroll', () => $('header').classList.toggle('off', scrollY > 8), { passive: true });

// The loupe over the first screenshot. Coordinates are in the app's own points (1440 x 900).
{
  const ZOOM = 1.6, W = 1440, H = 900;
  const stage = $('#stage'), pan = $('.pan', stage), lens = $('.lens', stage), glass = $('img', lens);
  const spots = $$('.spots button');
  let at = spots[0].dataset, on = 0, timer = 0, used = false, seen = false;

  // A spot gives its centre (x), or the left edge of a text (l) that should start just inside the glass.
  const place = ({ x, l, y }, glide) => {
    const w = stage.clientWidth, full = Math.max(w, 860), k = full / W;
    const d = Math.min(340, Math.max(200, w * .285)), r = d / 2;
    x = l ? +l + r * .84 / (k * ZOOM) : +x;
    // On a narrow screen the picture is wider than its frame and follows the loupe.
    const shift = Math.min(0, Math.max(w - full, w / 2 - x * k));
    stage.classList.toggle('glide', glide);
    pan.style.width = full + 'px';
    pan.style.transform = `translateX(${shift}px)`;
    lens.style.setProperty('--d', d + 'px');
    glass.style.width = full * ZOOM + 'px';
    lens.style.transform = `translate(${x * k + shift - r}px,${y * k - r}px)`;
    glass.style.transform = `translate(${r - x * k * ZOOM}px,${r - y * k * ZOOM}px)`;
  };
  const show = (i, glide = true) => {
    on = i;
    at = spots[i].dataset;
    spots.forEach((b, j) => b.setAttribute('aria-pressed', j === i));
    place(at, glide && !still.matches);
  };
  // It moves by itself only while it's on screen and nobody has touched it.
  const tick = () => {
    clearInterval(timer);
    if (seen && !used && !still.matches && !document.hidden) timer = setInterval(() => show((on + 1) % spots.length), 4200);
  };
  spots.forEach((b, i) => b.addEventListener('click', () => { used = true; tick(); show(i); }));
  stage.addEventListener('pointermove', e => {
    if (e.pointerType !== 'mouse') return;
    if (!used) { used = true; tick(); }
    const b = stage.getBoundingClientRect(), k = b.width / W;
    if (b.width >= 860) place({ x: Math.min(W, Math.max(0, (e.clientX - b.left) / k)), y: Math.min(H, Math.max(0, (e.clientY - b.top) / k)) }, false);
  });
  stage.addEventListener('pointerleave', () => show(on));
  new IntersectionObserver(([e]) => { seen = e.isIntersecting; tick(); }, { threshold: .3 }).observe(stage);
  document.addEventListener('visibilitychange', tick);
  new ResizeObserver(() => place(at, false)).observe(stage);
}

// A push un-ticks the files it changed.
{
  const button = $('#push'), rows = $$('#files [data-changed]'), all = 52;
  let pushed = false;
  button.addEventListener('click', () => {
    pushed = !pushed;
    rows.forEach(r => { r.classList.toggle('seen', !pushed); r.classList.toggle('new', pushed); });
    const n = pushed ? 7 - rows.length : 7;
    $('#seen').textContent = `${n} of ${all} viewed`;
    $('.files .track i').style.transform = `scaleX(${n / all})`;
    button.textContent = pushed ? 'Read them again' : 'Push a commit';
    $('#said').textContent = pushed ? 'schema.sql and charge.go changed and are unread again.' : 'All seven files are viewed.';
  });
}

// Spaces: a real sideways scroller, so two fingers on a trackpad work as in the app.
{
  const list = $('#spaces'), dots = $$('#dots button');
  const mark = i => {
    dots.forEach((b, j) => b.setAttribute('aria-pressed', j === i));
    $('#host').textContent = dots[i].dataset.host;
    $('#user').textContent = dots[i].dataset.user;
  };
  const go = i => list.scrollTo({ left: i * list.clientWidth, behavior: still.matches ? 'auto' : 'smooth' });
  dots.forEach((b, i) => b.addEventListener('click', () => go(i)));
  list.addEventListener('scroll', () => mark(Math.round(list.scrollLeft / list.clientWidth)), { passive: true });
  list.addEventListener('keydown', e => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!step) return;
    e.preventDefault();
    go(Math.min(dots.length - 1, Math.max(0, Math.round(list.scrollLeft / list.clientWidth) + step)));
  });
}

// Tabs
{
  const tabs = $$('[role=tab]');
  const pick = (t, focus) => {
    tabs.forEach(o => {
      o.setAttribute('aria-selected', o === t);
      o.tabIndex = o === t ? 0 : -1;
      $('#' + o.getAttribute('aria-controls')).hidden = o !== t;
    });
    if (focus) t.focus();
  };
  tabs.forEach((t, i) => {
    t.addEventListener('click', () => pick(t));
    t.addEventListener('keydown', e => {
      const to = { ArrowLeft: i - 1, ArrowRight: i + 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (to === undefined) return;
      e.preventDefault();
      pick(tabs[(to + tabs.length) % tabs.length], true);
    });
  });
}
