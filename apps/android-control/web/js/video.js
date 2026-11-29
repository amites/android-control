let firstFrameTimer = 0;
function feedError() {
  if (S.stream === 'error') return;
  cancelGestures(); ++feedEpoch;
  clearTimeout(firstFrameTimer); S.stream = 'error'; S.rtt = null;
  stopVideo(); cv.hidden = true; live.style.visibility = 'hidden'; live.removeAttribute('src');
  marks.replaceChildren(); hoverDot = null; S.elements = []; S.elState = 'idle'; renderElements();
  applyZoom(); showStageNote(); renderFeed(); renderChips();
  const epoch = feedEpoch;
  retryTimer = setTimeout(async () => {
    await loadInfo();
    if (epoch === feedEpoch) connect();
  }, 3000);
}
/* A picture came, or changed size (the phone turned): the stage takes its aspect, and the screen geometry is read
 * again so pointer positions map to the turned screen */
function refreshFrame() {
  if (S.mode !== 'live' || S.stream === 'error' || (V.on && !V.got) || !picW() || !picH()) return;
  if (S.stream === 'ok' && picW() === frameWidth && picH() === frameHeight) return;
  if (S.stream === 'ok') {
    cancelGestures(); marks.replaceChildren(); hoverDot = null; S.elements = []; S.elState = 'idle';
    loadInfo();
  }
  clearTimeout(firstFrameTimer);
  S.stream = 'ok'; stageMsg.hidden = true; picEl().style.visibility = '';
  frameWidth = picW(); frameHeight = picH();
  setRatio(frameWidth, frameHeight); syncMarksBox(); renderElements(); renderFeed(); renderChips();
}
/* The picture stream's id. Not crypto.randomUUID: that exists only in a secure context (HTTPS or localhost), not on a
 * page opened at a network address (viewer --lan without TLS) */
function newFeedId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), x => x.toString(16).padStart(2, '0')).join('');
}
/* Which picture a page opens: the phone's own H.264 when the viewer offers it (scrcpy-server at hand for this phone),
 * this page hasn't given it up and the browser has WebCodecs; otherwise MJPEG (the daemon's screenshots) */
function pickFeed(deviceVideo, givenUp, webCodecs) {
  return deviceVideo && !givenUp && webCodecs ? 'h264' : 'mjpeg';
}
function connect() {
  cancelGestures(); const epoch = ++feedEpoch;
  clearTimeout(firstFrameTimer); clearTimeout(retryTimer);
  stopVideo(); cv.hidden = true;
  feedId = newFeedId();
  S.stream = 'connecting'; frameWidth = frameHeight = 0;
  applyZoom();
  stageMsg.textContent = tr('正在连接画面…'); delete stageMsg.dataset.note; stageMsg.hidden = false;
  const next = live.cloneNode(false); next.removeAttribute('src'); next.hidden = false; next.style.visibility = 'hidden';
  live.replaceWith(next); live.removeAttribute('src'); live = next;
  if (!S.serial) { feedError(); return; }
  const q = 'serial=' + encodeURIComponent(S.serial) + '&feed=' + encodeURIComponent(feedId);
  if (pickFeed(S.deviceVideo, V.noDevice, 'VideoDecoder' in window) === 'h264') {
    V.on = true; next.hidden = true; cv.style.visibility = 'hidden'; cv.hidden = false;
    startVideo(q);
  } else {
    next.onload = () => { if (epoch === feedEpoch) refreshFrame(); };
    next.onerror = () => { if (epoch === feedEpoch) feedError(); };
    next.src = '/stream?' + q;
  }
  firstFrameTimer = setTimeout(() => {
    if (epoch !== feedEpoch) return;
    if (V.on && !V.got) { giveUpVideo(false); connect(); }
    else feedError();
  }, FIRST_FRAME_MS);
  renderFeed(); renderChips();
}
/* How long the first frame may take before this picture is given up */
const FIRST_FRAME_MS = 9000;
/* ---------- The phone's own H.264: scrcpy-server encodes the screen on the phone, the viewer passes it on, WebCodecs
 * decodes it here (the browser picks hardware) onto the canvas. Messages: 1 type byte + 4-byte length + payload ---------- */
const MSG_CONFIG = 0, MSG_KEY = 1, MSG_DELTA = 2;
/* Giving the H.264 up for MJPEG. The viewer says it can't be had (404: no scrcpy-server, the daemon can't stream) or
 * the browser can't decode it: not tried again on this page. Only the first frame being late (the viewer or daemon
 * restarting): tried again a while later, a few times at most, so a picture that really can't be had doesn't keep
 * breaking the MJPEG one */
const VIDEO_RETRY_MS = [30000, 60000, 120000];
function giveUpVideo(permanent) {
  // one retry waits at a time: giving up again replaces it, switching devices clears it (info.js)
  clearTimeout(V.retryTimer); V.retryTimer = 0;
  V.noDevice = true;
  if (permanent) return;
  const n = V.retries = (V.retries || 0) + 1;
  if (n > VIDEO_RETRY_MS.length) return;
  V.retryTimer = setTimeout(() => {
    V.retryTimer = 0; V.noDevice = false;
    if (S.mode === 'live') connect();
  }, VIDEO_RETRY_MS[n - 1]);
}
/* The H.264 stream ended: after frames it broke, and is reconnected as usual; before any, only a clear "no" (`refused`:
 * 404, a codec the browser can't decode) gives it up for good, anything else is tried again later, MJPEG meanwhile */
function videoEnded(got, refused) {
  if (got) { feedError(); return; }
  giveUpVideo(refused);
  connect();
}
function stopVideo() {
  if (V.ctrl) V.ctrl.abort();
  V.ctrl = null; V.on = false; V.got = false; V.rate = null; V.stream = ''; V.recv = 0; V.acked = 0; V.acking = 0; V.reported = 0;
  V.bytes = 0; V.codec = ''; V.conf = null;
  if (V.dec && V.dec.state !== 'closed') { try { V.dec.close(); } catch { /* closed already */ } }
  V.dec = null;
}
/* ---------- What the page reads from the H.264 itself: the picture size a key frame's SPS announces. When the phone
 * turns, scrcpy restarts its encoder and the next key frame has an SPS with the new size; the decoder is configured
 * again for it ---------- */
/* The NAL units of an Annex-B buffer (start codes 00 00 01 and 00 00 00 01) */
function annexbNals(b) {
  const out = [];
  let start = -1;
  const end = i => { let e = i; while (e > start && b[e - 1] === 0) e--; return e; };
  for (let i = 0; i + 2 < b.length;) {
    if (b[i] === 0 && b[i + 1] === 0 && b[i + 2] === 1) {
      if (start >= 0) out.push(b.subarray(start, end(i)));
      i += 3; start = i;
    } else i++;
  }
  if (start >= 0 && start < b.length) out.push(b.subarray(start));
  return out;
}
/* Profiles whose SPS carries chroma format, bit depths and scaling lists */
const HIGH_PROFILES = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
/* The picture size (after cropping) an SPS NAL unit says, or null if it can't be read */
function spsSize(nal) {
  // the RBSP: no header byte, no emulation-prevention bytes (00 00 03)
  const rb = [];
  for (let i = 1, zeros = 0; i < nal.length; i++) {
    const x = nal[i];
    if (zeros >= 2 && x === 3) { zeros = 0; continue; }
    rb.push(x); zeros = x === 0 ? zeros + 1 : 0;
  }
  let pos = 0;
  const bit = () => {
    if (pos >= rb.length * 8) throw new RangeError('SPS cut short');
    const v = (rb[pos >> 3] >> (7 - (pos & 7))) & 1; pos++; return v;
  };
  const bits = n => { let v = 0; for (let k = 0; k < n; k++) v = v * 2 + bit(); return v; };
  const ue = () => { let z = 0; while (!bit()) if (++z > 31) throw new RangeError('bad Exp-Golomb code'); return 2 ** z - 1 + bits(z); };
  const se = () => { const k = ue(); return k % 2 ? (k + 1) / 2 : -k / 2; };
  try {
    const profile = bits(8); bits(16); ue();   // constraint flags and level; seq_parameter_set_id
    let chroma = 1, separate = 0;
    if (HIGH_PROFILES.includes(profile)) {
      chroma = ue(); if (chroma === 3) separate = bit();
      ue(); ue(); bit();                         // bit depths; qpprime_y_zero_transform_bypass
      if (bit()) {                               // scaling matrices
        for (let i = 0; i < (chroma === 3 ? 12 : 8); i++) {
          if (!bit()) continue;
          let last = 8, next = 8;
          for (let j = 0; j < (i < 6 ? 16 : 64); j++) { if (next) next = (last + se() + 256) % 256; last = next || last; }
        }
      }
    }
    ue();                                        // log2_max_frame_num_minus4
    const poc = ue();
    if (poc === 0) ue();
    else if (poc === 1) { bit(); se(); se(); const n = ue(); for (let i = 0; i < n; i++) se(); }
    ue(); bit();                                 // max_num_ref_frames; gaps_in_frame_num_allowed
    const wMbs = ue() + 1, hUnits = ue() + 1, frameMbsOnly = bit();
    if (!frameMbsOnly) bit();                    // mb_adaptive_frame_field
    bit();                                       // direct_8x8_inference
    let w = wMbs * 16, h = (2 - frameMbsOnly) * hUnits * 16;
    if (bit()) {                                 // frame cropping
      const l = ue(), r = ue(), t = ue(), btm = ue();
      const mono = chroma === 0 || separate;
      const cx = mono || chroma === 3 ? 1 : 2, cy = (mono || chroma !== 1 ? 1 : 2) * (2 - frameMbsOnly);
      w -= cx * (l + r); h -= cy * (t + btm);
    }
    return w > 0 && h > 0 ? { w, h } : null;
  } catch { return null; }
}
/* The picture size a key frame announces (its SPS), or null when it has none */
function keyFrameSize(data) {
  for (const n of annexbNals(data)) if ((n[0] & 0x1f) === 7) return spsSize(n);
  return null;
}
/* The decoder's configuration: Annex-B (parameter sets in the key frames, so no description), with the size when known */
function videoConfig(codec, size) {
  const c = { codec, optimizeForLatency: true };
  if (size) { c.codedWidth = size.w; c.codedHeight = size.h; }
  return c;
}
/* The decoder needs configuring (again) before a key frame: not yet, another codec string, or another size (the phone
 * turned). `conf`: what it was configured with */
function needsConfigure(conf, codec, size) {
  if (!conf || conf.codec !== codec) return true;
  return !!size && (!conf.size || conf.size.w !== size.w || conf.size.h !== size.h);
}
/* The canvas takes the decoded frame's size (the video is the screen as it is turned now, at its real aspect: it is
 * neither turned nor cropped here); whether that changed it */
function fitCanvas(c, w, h) {
  if (c.width === w && c.height === h) return false;
  c.width = w; c.height = h;
  return true;
}
async function startVideo(q) {
  const ctrl = new AbortController(); V.ctrl = ctrl;
  // `refused`: this way can't work (see videoEnded)
  const ended = (refused = false) => {
    if (V.ctrl !== ctrl) return;   // another connection already
    const got = V.got;
    stopVideo();
    videoEnded(got, refused);
  };
  // connect() checks too; a browser without WebCodecs never gets here
  if (!('VideoDecoder' in window)) return ended(true);
  const onFrame = f => {
    if (V.ctrl !== ctrl) { f.close(); return; }
    const w = f.displayWidth, h = f.displayHeight;
    fitCanvas(cv, w, h);
    cvx.drawImage(f, 0, 0, w, h);
    f.close();
    // pictures came this way: earlier failures don't count any more, a later one may be retried as often again
    if (!V.got) V.retries = 0;
    V.got = true;
    refreshFrame();
  };
  try {
    const r = await fetch(`/video?${q}${lowBandwidthOn() ? '&low=1' : ''}`, { signal: ctrl.signal, headers: { 'X-Actl-Lang': LANG } });
    if (loggedOut(r)) return;
    if (!r.ok || !r.body) return ended(r.status === 404);
    const rd = r.body.getReader();
    let buf = new Uint8Array(0);
    for (;;) {
      const { value, done } = await rd.read();
      if (V.ctrl !== ctrl) return;
      if (done) return ended();
      V.bytes += value.length; V.recv += value.length;
      const n = new Uint8Array(buf.length + value.length); n.set(buf); n.set(value, buf.length); buf = n;
      while (buf.length >= 5) {
        const len = ((buf[1] << 24) | (buf[2] << 16) | (buf[3] << 8) | buf[4]) >>> 0;
        if (buf.length < 5 + len) break;
        const kind = buf[0], body = buf.slice(5, 5 + len);
        buf = buf.slice(5 + len);
        if (kind === MSG_CONFIG) {
          const c = JSON.parse(new TextDecoder().decode(body));
          if (c.codec !== V.codec) {
            let ok = false;
            try { ok = (await VideoDecoder.isConfigSupported(videoConfig(c.codec))).supported; } catch { /* taken as unsupported */ }
            if (!ok) return ended(true);
            if (V.ctrl !== ctrl) return;
          }
          V.codec = c.codec; V.stream = c.stream || '';
          if (!V.dec) V.dec = new VideoDecoder({ output: onFrame, error: () => ended() });
        } else if ((kind === MSG_KEY || kind === MSG_DELTA) && V.dec && V.codec) {
          if (kind === MSG_KEY) {
            const size = keyFrameSize(body);
            if (needsConfigure(V.conf, V.codec, size)) { V.dec.configure(videoConfig(V.codec, size)); V.conf = { codec: V.codec, size }; }
          }
          if (V.dec.state === 'configured') {
            V.dec.decode(new EncodedVideoChunk({ type: kind === MSG_KEY ? 'key' : 'delta', timestamp: V.ts += FRAME_US, data: body }));
          }
        }
      }
    }
  } catch {
    if (!ctrl.signal.aborted) ended();
  }
}
/* Timestamps for the decoder: only their order matters (frames are shown as they come) */
const FRAME_US = 16667;
/* The H.264 picture's traffic, once a second, shown under the picture */
setInterval(() => { if (V.on) { V.rate = V.bytes; V.bytes = 0; renderFeed(); } }, 1000);
/* Telling the viewer how much was read: on a slow link, or with data piling up in a tunnel, it holds frames back and
 * skips to a key frame instead of letting the picture fall further and further behind. A report counts once the viewer
 * has it; a lost one is sent again next round (it would otherwise wait for it). At most two reports on the way: over
 * Wi-Fi one takes a few hundred ms now and then, the next needn't wait for it */
setInterval(() => {
  if (!V.on || !V.stream || V.recv === V.acked || V.acking >= 2 || V.recv === V.reported) return;
  const stream = V.stream, bytes = V.recv;
  V.acking = (V.acking || 0) + 1; V.reported = bytes;
  fetch('/api/video/ack', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ stream, bytes }) })
    .then(r => { if (r.ok && V.stream === stream) V.acked = Math.max(V.acked, bytes); else if (V.stream === stream) V.reported = V.acked; })
    .catch(() => { if (V.stream === stream) V.reported = V.acked; })
    .finally(() => { if (V.stream === stream) V.acking = Math.max(0, V.acking - 1); });
}, 100);
function renderFeed() {
  const dot = $('#feed-dot'), txt = $('#feed-text');
  dot.className = 'feed-dot';
  if (S.mode === 'demo') { txt.textContent = tr('演示画面 · 本地模拟'); return; }
  if (S.mode === 'detecting' || S.stream === 'connecting') { dot.classList.add('wait'); txt.textContent = tr('正在连接画面…'); return; }
  if (frame.hasAttribute('data-absent')) { dot.classList.add('wait'); txt.textContent = tr('等待设备连接'); return; }
  if (S.stream === 'error') { dot.classList.add('off'); txt.textContent = tr('画面断开 · 自动重试中'); return; }
  if (!dims()) { dot.classList.add('wait'); txt.textContent = tr('画面已连接 · 等待屏幕尺寸和方向，仅可观看'); return; }
  const codec = V.on ? ` · H.264${V.rate != null ? ` ${Math.round(V.rate / 1024)} KB/s` : ''}` : ' · MJPEG';
  const low = V.on && lowBandwidthOn() ? ` · ${tr('弱网模式')}` : '';
  const input = S.liveTouch ? '' : ` · ${tr('adb 输入')}`;
  txt.textContent = `${tr('实时画面')}${codec}${low}${input}${S.rtt != null ? ` · ${tr('操作往返')} ${S.rtt} ms` : ''}`;
}

/* ================================================================
 * Device: state, switching
 * ================================================================ */
