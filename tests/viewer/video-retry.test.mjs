import assert from 'node:assert/strict';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { viewerPage } from './page.mjs';

const html = viewerPage();
const src = html.match(/^const VIDEO_RETRY_MS = .*$/m)[0] + '\n' + html.match(/^function giveUpVideo\([^]*?^}/m)[0]
  + '\n' + html.match(/^function videoEnded\([^]*?^}/m)[0];

function load() {
  const timers = [], ctx = { V: {}, S: { mode: 'live' }, connects: 0, errors: 0 };
  // a timer's id is its place in the list, from 1 (as in a browser, 0 is never one)
  ctx.setTimeout = (f, ms) => timers.push({ f, ms });
  ctx.clearTimeout = id => { if (timers[id - 1]) timers[id - 1].cleared = true; };
  ctx.connect = () => { ctx.connects++; };
  ctx.feedError = () => { ctx.errors++; };
  runInNewContext(src + '\nthis.giveUpVideo = giveUpVideo; this.videoEnded = videoEnded;', ctx);
  return { ctx, timers };
}

test('the H.264 that never answered is tried again, a few times at most, MJPEG meanwhile', () => {
  const { ctx, timers } = load();
  for (const [i, ms] of [30000, 60000, 120000].entries()) {
    ctx.giveUpVideo(false);
    assert.equal(ctx.V.noDevice, true, 'MJPEG meanwhile');
    const t = timers[i];
    assert.equal(t.ms, ms);
    t.f();
    assert.equal(ctx.V.noDevice, false, 'H.264 again');
    assert.equal(ctx.connects, i + 1, 'and connected for it');
  }
  const before = ctx.connects;
  ctx.giveUpVideo(false);
  assert.equal(timers.length, 3, 'no more after three');
  assert.equal(ctx.V.noDevice, true);
  assert.equal(ctx.connects, before);
});

test('the H.264 the viewer refused (no scrcpy-server, a codec the browser can\'t decode) is not tried again', () => {
  const { ctx, timers } = load();
  ctx.giveUpVideo(true);
  assert.equal(ctx.V.noDevice, true);
  assert.equal(timers.length, 0);
});

// Gone before its first frame without being refused (a restart, a dropped connection): tried again later, not given
// up for good; refused: given up; gone after frames: reconnected as it was
test('the H.264 lost before its first frame is tried again later, one refused is not', () => {
  const { ctx, timers } = load();
  ctx.videoEnded(false, false);
  assert.equal(ctx.V.noDevice, true, 'MJPEG meanwhile');
  assert.equal(timers.length, 1, 'and the H.264 again later');
  assert.equal(ctx.connects, 1);
  ctx.videoEnded(false, true);
  assert.equal(timers.filter(t => !t.cleared).length, 0, 'refused: no retry');
  ctx.videoEnded(true, false);
  assert.equal(ctx.errors, 1, 'after frames: reconnected the same way');
});

// One retry waits at a time: giving up again replaces it, so an old one doesn't reconnect out of turn later
test('giving up again replaces the retry that was waiting', () => {
  const { ctx, timers } = load();
  ctx.giveUpVideo(false);
  ctx.giveUpVideo(false);
  assert.equal(timers.filter(t => !t.cleared).length, 1);
  assert.equal(timers[0].cleared, true);
  ctx.giveUpVideo(true);
  assert.equal(timers.filter(t => !t.cleared).length, 0, 'given up for good: none left');
});

test('a retry after the page left the live picture (demo) doesn\'t connect', () => {
  const { ctx, timers } = load();
  ctx.giveUpVideo(false);
  ctx.S.mode = 'demo';
  timers[0].f();
  assert.equal(ctx.connects, 0);
  assert.equal(ctx.V.noDevice, false);
});
