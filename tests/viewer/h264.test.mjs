import assert from 'node:assert/strict';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { viewerPage } from './page.mjs';

const html = viewerPage();
const fn = name => html.match(new RegExp(`^function ${name}\\([^]*?^}`, 'm'))[0];
const constant = name => html.match(new RegExp(`^const ${name} = .*$`, 'm'))[0];

// The page's own H.264 helpers, as pure functions
const h264 = runInNewContext(
  [constant('HIGH_PROFILES'), ...['annexbNals', 'spsSize', 'keyFrameSize', 'videoConfig', 'needsConfigure', 'fitCanvas', 'pickFeed'].map(fn)].join('\n')
    + '\n({ annexbNals, spsSize, keyFrameSize, videoConfig, needsConfigure, fitCanvas, pickFeed })',
  {},
);

const hex = h => Uint8Array.from(h.match(/../g), b => parseInt(b, 16));
// SPS and PPS as x264 writes them (ffmpeg's testsrc2): High 1080×2340 (cropped from 1088×2352), Baseline 592×1280
// (no cropping), Main 2400×1080 (the phone turned; cropped from 2400×1088)
const SPS_HIGH_PORTRAIT = '67640032acd940440127e59f011000000300100000030020f1831960';
const SPS_BASELINE = '6742c01fd900940a1b011000000300100000030020f1832480';
const SPS_MAIN_LANDSCAPE = '674d4032eca012c044fcb80880000003008000000301078c18cb';
const PPS = '68ebe3cb22c0';
const IDR = '65888400';
const keyFrame = sps => hex(`00000001${sps}00000001${PPS}000001${IDR}`);

test('the picture size comes from the key frame\'s SPS, cropping included', () => {
  assert.deepEqual({ ...h264.keyFrameSize(keyFrame(SPS_HIGH_PORTRAIT)) }, { w: 1080, h: 2340 });
  assert.deepEqual({ ...h264.keyFrameSize(keyFrame(SPS_BASELINE)) }, { w: 592, h: 1280 });
  assert.deepEqual({ ...h264.keyFrameSize(keyFrame(SPS_MAIN_LANDSCAPE)) }, { w: 2400, h: 1080 }, 'the phone turned');
  assert.equal(h264.keyFrameSize(hex(`00000001${IDR}`)), null, 'a frame without an SPS says nothing');
  assert.equal(h264.spsSize(hex('6764')), null, 'a cut-off SPS is no size');
});

test('NAL units are cut at both kinds of start code, without the zero before a four-byte one', () => {
  const nals = h264.annexbNals(hex('00000001aa00000001bbcc000001dd'));
  assert.deepEqual(Array.from(nals, n => Array.from(n)), [[0xaa], [0xbb, 0xcc], [0xdd]]);
  assert.equal(h264.annexbNals(hex('aabb')).length, 0, 'no start code, no NAL unit');
});

test('the decoder is configured for Annex-B, and again when the codec or the size changes (the phone turned)', () => {
  const c = h264.videoConfig('avc1.640032', { w: 1080, h: 2340 });
  assert.deepEqual({ ...c }, { codec: 'avc1.640032', optimizeForLatency: true, codedWidth: 1080, codedHeight: 2340 });
  assert.equal('description' in c, false, 'Annex-B: the parameter sets are in the key frames');
  assert.deepEqual({ ...h264.videoConfig('avc1.42c01f') }, { codec: 'avc1.42c01f', optimizeForLatency: true });
  const conf = { codec: 'avc1.640032', size: { w: 1080, h: 2340 } };
  assert.equal(h264.needsConfigure(null, 'avc1.640032', conf.size), true, 'not configured yet');
  assert.equal(h264.needsConfigure(conf, 'avc1.640032', { w: 1080, h: 2340 }), false, 'the same stream goes on');
  assert.equal(h264.needsConfigure(conf, 'avc1.640032', null), false, 'a key frame without an SPS changes nothing');
  assert.equal(h264.needsConfigure(conf, 'avc1.640032', { w: 2340, h: 1080 }), true, 'turned: a new size');
  assert.equal(h264.needsConfigure(conf, 'avc1.4d4032', conf.size), true, 'a new codec string');
});

test('the canvas takes the decoded frame\'s size, turned or not, without cropping', () => {
  const cv = { width: 300, height: 150 };
  assert.equal(h264.fitCanvas(cv, 1080, 2340), true);
  assert.deepEqual(cv, { width: 1080, height: 2340 });
  assert.equal(h264.fitCanvas(cv, 1080, 2340), false, 'unchanged: the canvas isn\'t cleared');
  assert.equal(h264.fitCanvas(cv, 2340, 1080), true);
  assert.deepEqual(cv, { width: 2340, height: 1080 });
});

test('the phone\'s H.264 when it can be had and decoded, MJPEG otherwise', () => {
  assert.equal(h264.pickFeed(true, false, true), 'h264');
  assert.equal(h264.pickFeed(false, false, true), 'mjpeg', 'no scrcpy-server for this phone');
  assert.equal(h264.pickFeed(true, true, true), 'mjpeg', 'given up on this page');
  assert.equal(h264.pickFeed(true, false, false), 'mjpeg', 'no WebCodecs (http:// at a network address)');
});

test('the page neither turns nor crops the picture', () => {
  const code = html.slice(html.indexOf('<script>'), html.lastIndexOf('</script>')).replace(/^const EN = .*$/m, '').replace(/\/\*[^]*?\*\//g, '');
  assert.doesNotMatch(code, /\.rotate\(/, 'no canvas rotation');
  assert.doesNotMatch(code, /wdaTurn|mjpegTurn|V\.crop|c\.annexb|frameRotation/);
  const dims = fn('dims');
  assert.doesNotMatch(dims, /rotation/, 'the screen geometry is taken as it is turned now');
});

test('the toolbar has Back, Home and Recents and presses only the phone\'s buttons', () => {
  const keys = [...html.matchAll(/data-key="([a-z_]+)"/g)].map(m => m[1]);
  assert.deepEqual(keys, ['back', 'home', 'recents', 'lock', 'volume_down', 'volume_up']);
  const { buttonRequest } = runInNewContext(constant('PHONE_KEYS') + '\n' + fn('buttonRequest') + '\n({ buttonRequest })', {});
  for (const k of keys) assert.deepEqual({ ...buttonRequest(k) }, { button: k });
  assert.equal(buttonRequest('siri'), null);
  for (const icon of ['back', 'recents']) assert.match(html, new RegExp(`^  ${icon}: '<`, 'm'), `the ${icon} icon`);
  const EN = JSON.parse(html.match(/^const EN = (\{.*\});$/m)[1]);
  for (const label of ['返回', '最近使用的应用', '电源键（锁屏）']) assert.ok(EN[label], label);
});

test('English is the default language; Chinese when the viewer or the page says so', () => {
  const { pickLang } = runInNewContext(fn('pickLang') + '\n({ pickLang })', {});
  assert.equal(pickLang(null, undefined), 'en', 'a page opened as a file');
  assert.equal(pickLang(null, 'en'), 'en');
  assert.equal(pickLang(null, 'zh'), 'zh', 'ANDROID_CONTROL_LANG=zh');
  assert.equal(pickLang('zh', 'en'), 'zh', 'picked on the page');
  assert.equal(pickLang('fr', 'zh'), 'zh', 'nothing usable saved');
  assert.match(html, /^<html lang="en">$/m);
});

test('no system-alert overlay and no iOS wording left on the page', () => {
  assert.doesNotMatch(html, /sys-alert|alertLoop|\/api\/alert|\/api\/sign/);
  const code = html.replace(/^const EN = .*$/m, '');
  assert.doesNotMatch(code, /iPhone|iPad|\biOS\b|WebDriverAgent|\bWDA\b|SpringBoard|HEVC|bundle id/);
});
