/* The way to a ready device, in order: the first one the daemon's state fails at is where it is stuck */
const CHECKS = [
  { name: tr('USB 连接'), fail: ['Absent'], hint: tr('用能传数据的线连上设备，在「设置 › 开发者选项」里打开「USB 调试」。') },
  { name: tr('允许 USB 调试'), fail: ['NeedsTrust'], hint: tr('解锁设备，在「允许 USB 调试吗？」里点「允许」（可以勾上「一律允许使用这台计算机进行调试」）。') },
  { name: tr('adb 连接'), fail: ['Offline'], hint: tr('adb 显示设备离线：重新插拔数据线；还不行就在开发者选项里撤销 USB 调试授权，再允许一次。') },
  { name: tr('准备设备'), fail: ['Preparing'], hint: '' },
  { name: tr('由这个实例控制'), fail: ['ClaimedElsewhere', 'NeedsSelection'], hint: '' }
];
/* States under way or decided elsewhere: what is going on */
const STATE_HINT = {
  Preparing: tr('正在读取屏幕、准备 scrcpy-server，通常几秒。'),
  ClaimedElsewhere: tr('另一个 android-control 实例正在控制这台设备。'),
  NeedsSelection: tr('还没选要控制的设备：在上方选一台，或运行 <code>android-control select</code>。')
};
/* The live finger and Unicode typing need scrcpy-server; without it adb's input does the rest */
const LIVE_INPUT_OFF = tr('不可用 · 运行 android-control doctor 查看原因');
let statusTimerId = 0, statusSequence = 0;
function refreshStatusSoon() { clearTimeout(statusTimerId); statusTimerId = setTimeout(loadDeviceState, 600); }
function renderDeviceStateUI() {
  $('#pane-dev').dataset.noDevice = String(S.mode === 'live' && !S.serial);
  renderDevices(); renderChips(); renderFeed(); if (S.devTab === 'status') renderStatusPanel();
}
function applyDaemonState(v) {
  S.daemon = v;
  S.devices = v?.devices || []; S.devicesFixed = !!v?.fixed; S.devicesErr = ''; S.statusErr = '';
  renderDeviceStateUI();
}
function applyStatusState(v) {
  if (v?.busy) { refreshStatusSoon(); return; }
  S.dstatus = v;
  S.statusErr = '';
  renderDeviceStateUI();
}
async function loadDeviceState() {
  if (S.mode === 'demo') {
    S.daemon = { state: 'Ready', state_text: tr('就绪'), device: demoDev, auto_unlock: true, live_input: true };
    S.dstatus = { ready: true, locked: D.screen === 'lock', foreground: foreground(), width: DW(), height: DH(), live_input: true };
    S.devices = DEMO_DEVICES.map(d => ({ ...d, controlled: d === demoDev })); S.statusErr = ''; S.devicesErr = '';
  } else if (S.mode === 'live') {
    const serial = S.serial, sequence = ++statusSequence;
    // /api/daemon brings the device list too (from the same snapshot): two requests a round
    const [d, s] = await Promise.allSettled([api('/api/daemon'), api('/api/status')]);
    const l = d;
    // Video can reconnect while the same device is still waiting for USB debugging to be allowed.
    if (serial !== S.serial || sequence !== statusSequence) return;
    S.daemon = d.status === 'fulfilled' ? d.value : null;
    // busy: the phone was busy with one of the user's actions, so the check gave way; what was shown stays, asked again soon
    if (s.status === 'fulfilled' && s.value.busy) refreshStatusSoon();
    else S.dstatus = s.status === 'fulfilled' ? s.value : null;
    S.statusErr = d.status === 'rejected' ? String(d.reason.message) : s.status === 'rejected' ? String(s.reason.message) : '';
    if (l.status === 'fulfilled') { S.devices = l.value.devices || []; S.devicesFixed = !!l.value.fixed; S.devicesErr = ''; } else { S.devices = []; S.devicesErr = String(l.reason.message); }
  }
  renderDeviceStateUI();
}
function renderDevices() {
  if (S.mode === 'detecting') return;
  if (!S.devices.length) {
    deviceEl.innerHTML = `<option>${esc(S.serial ? tr('当前设备') : tr('没有设备'))}</option>`; deviceEl.disabled = true;
    deviceEl.title = S.devicesErr || ''; pickerSync.device(); return;
  }
  const cur = S.devices.find(d => d.controlled);
  const labels = S.devices.map(deviceOptionLabel);
  deviceEl.innerHTML = S.devices.map((d, index) => {
    const name = labels[index];
    const duplicate = labels.indexOf(name) !== labels.lastIndexOf(name);
    const label = duplicate ? name + ' · ' + d.serial : name;
    return `<option value="${esc(d.serial)}"${d.controlled ? ' selected' : ''}>${esc(label)}</option>`;
  }).join('')
    + `<option value="auto"${cur ? '' : ' selected'}>${tr('自动选择')}</option>`;
  deviceEl.disabled = guarded() || S.switching || S.devicesFixed;
  deviceEl.title = [deviceEl.selectedOptions[0]?.textContent, S.devicesFixed && tr('已用 ANDROID_SERIAL 固定设备，不能切换')].filter(Boolean).join(' · ');
  pickerSync.device();
}
deviceEl.addEventListener('change', () => selectDevice(deviceEl.value));
$('#nav-devices').addEventListener('click', ev => {
  const row = ev.target.closest('button[data-device]');
  if (row && !row.disabled && row.getAttribute('aria-current') !== 'true') selectDevice(row.dataset.device);
});
async function selectDevice(v) {
  if (guarded() || S.switching || S.devicesFixed) return;
  if (S.mode === 'demo') {
    const next = v === 'auto' ? demoDev : DEMO_DEVICES.find(d => d.serial === v);
    if (!next || next === demoDev) { show(v === 'auto' ? `${tr('已改为自动选择：继续控制')} ${demoDev.name}` : tr('已经在控制这台设备')); return; }
    demoDev = next; D.screen = 'home'; D.focused = false;
    applyDemoGeometry(); renderDemo(); await loadDeviceState();
    S.appsState = 'idle'; if (S.devTab === 'apps') loadApps();
    show(`${tr('已切换到')} ${next.name}${tr('（演示）')}`);
    return;
  }
  cancelGestures(); S.switching = true; deviceEl.disabled = true; pickerSync.device();
  try {
    const r = await act('/api/select', { device: v }, true);
    // input comes back once /api/info has confirmed the device
    if (r.ok) { const u = S.serial; await loadInfo(); if (S.serial === u) show(r.message || tr('已经在控制这台设备')); }
  } finally { S.switching = false; renderFeed(); renderElements(); await loadDeviceState(); }
}
function renderChips() {
  const c = $('#chips'), d = S.daemon, s = S.dstatus;
  if (S.mode === 'detecting') { c.innerHTML = ''; return; }
  const chips = [];
  if (frame.hasAttribute('data-absent')) { c.replaceChildren(); return; }
  const ready = d?.state === 'Ready';
  chips.push(`<span class="chip"><span class="chip-dot ${ready ? 'ok' : d ? 'warn' : S.stream === 'error' ? 'off' : 'warn'}"></span><span>${ready ? tr('就绪') : d ? tr('未就绪') : S.stream === 'error' ? tr('画面断开') : tr('连接中')}</span></span>`);
  // not known whether locked: not shown
  if (s && s.locked != null) {
    chips.push(`<span class="chip"><span class="k">${tr('屏幕')}</span><span>${s.locked ? tr('已锁定') : tr('未锁定')}</span></span>`);
  }
  // first: the most important to see, and the row may be cut off on the right
  if (S.readOnly) chips.unshift(`<span class="chip" title="${esc(S.login.name)}"><span class="chip-dot warn"></span><span>${tr('只读')}</span></span>`);
  c.innerHTML = chips.join('');
}
// Keep the native disclosures and focused device buttons intact between status polls.
function navigatorHTML(id, html) {
  const node = $(id);
  if (node.navMarkup !== html) { node.innerHTML = html; node.navMarkup = html; }
}
function renderStatusPanel() {
  const d = S.daemon, s = S.dstatus, dev = d?.device;
  const list = S.devices.length ? S.devices : dev?.serial ? [dev] : [];
  const selected = dev?.serial || S.serial;
  const entries = list.map(item => {
    const active = !!item.controlled || item.serial === selected;
    const title = item.name || item.model || item.serial;
    const model = item.model;
    const duplicate = list.some(other => other.serial !== item.serial && deviceOptionLabel(other) === deviceOptionLabel(item));
    const sub = [model && model !== title && model, osVersion(item), duplicate && item.serial].filter(Boolean).join(' · ');
    return `<li><button type="button" class="nav-device" data-device="${esc(item.serial)}" aria-current="${active}" ${S.devicesFixed || guarded() || S.switching ? 'disabled' : ''}>
      ${icon(item.family === 'tablet' ? 'tablet' : 'phone')}<span class="nav-device-copy"><span class="device-name">${esc(title)}</span>${sub ? `<span class="device-sub">${esc(sub)}</span>` : ''}</span></button></li>`;
  });
  const empty = S.mode === 'detecting' ? tr('正在查找…') : S.devicesErr ? tr('不可用') : tr('没有设备');
  navigatorHTML('#nav-devices', entries.join('') || `<li class="nav-device nav-device-empty">${icon('phone')}${esc(empty)}</li>`);

  const screen = dims() || (S.display?.width > 0 && { W: S.display.width, H: S.display.height });
  const fact = ([k, v], mono = false) => `<div class="fact"><dt class="fact-k">${esc(k)}</dt><dd class="fact-v${mono ? ' mono' : ''}">${esc(v)}</dd></div>`;
  const live = s?.live_input ?? d?.live_input;
  const facts = [
    [tr('状态'), d?.state_text],
    [tr('前台 App'), s?.foreground], [tr('屏幕'), s?.locked != null && (s.locked ? tr('已锁定') : tr('未锁定'))],
    [tr('实时操作'), live == null ? null : live ? tr('可用（scrcpy）') : LIVE_INPUT_OFF],
    [tr('屏幕尺寸'), screen && `${Math.round(screen.W)} × ${Math.round(screen.H)} pt`],
    [tr('自动解锁'), d && (d.unlock_disabled ? tr('已停用（android-control unlock-reset 恢复）') : d.auto_unlock ? tr('已开启') : tr('未开启'))]
  ].filter(([,v]) => v);
  $('#nav-facts').hidden = !selected || !facts.length;
  navigatorHTML('#nav-facts', facts.map(row => fact(row)).join(''));
  const ids = [[tr('型号'), dev?.model], [tr('厂商'), dev?.manufacturer], [tr('序列号'), selected]].filter(([,v]) => v);
  $('#device-identifiers').hidden = !ids.length;
  navigatorHTML('#nav-ids', ids.map(row => fact(row, true)).join(''));

  const error = S.statusErr || S.devicesErr;
  const failAt = CHECKS.findIndex(check => check.fail.includes(d?.state));
  const checks = d?.state === 'Ready' ? CHECKS : CHECKS.slice(0, failAt + 1);
  const rows = checks.map((c,i) => {
    const issue = i === failAt;
    const busy = issue && d.state === 'Preparing';
    const hint = issue && (c.hint || STATE_HINT[d.state]);
    const label = issue ? (busy ? tr('进行中') : tr('需要处理')) : tr('已完成');
    return `<li>${icon(issue ? (busy ? 'loader' : 'info') : 'check', issue ? (busy ? 'spin' : '') : 'check-ok')}
      <div><span class="check-name">${c.name}<span class="sr-only">${tr('：')}${label}</span></span>
      ${hint ? `<span class="check-hint">${hint}</span>` : ''}
      ${issue && d.last_error ? `<span class="check-err">${esc(d.last_error)}</span>` : ''}</div></li>`;
  });
  navigatorHTML('#nav-checks', (rows.length ? `<ol class="nav-check-list">${rows.join('')}</ol>` : '') +
    (error || !d ? `<p class="check-hint">${esc(error || tr('还没有拿到守护进程状态。'))}</p>` : ''));
}

/* ================================================================
 * 应用
 * ================================================================ */
async function loadApps() {
  S.appsState = 'loading'; renderApps();
  const sys = $('#app-sys').checked, target = S.serial;
  try {
    if (S.mode === 'demo') { await sleep(350); S.apps = sys ? ALL_APPS.map(a => ({ name: a.name, package: a.package })) : []; }
    else {
      const result = await api(`/api/apps?system=${sys ? 1 : 0}`);
      if (target !== S.serial || sys !== $('#app-sys').checked) return;
      S.apps = result.apps || [];
    }
    S.appsState = 'ok';
  } catch (e) { if (target !== S.serial || sys !== $('#app-sys').checked) return; S.appsState = 'error'; S.appsErr = String(e.message || e); }
  renderApps();
}
function renderApps() {
  const ul = $('#apps'), q = $('#app-q').value.trim().toLowerCase(), lock = guarded();
  const list = S.apps.filter(a => !q || a.name.toLowerCase().includes(q) || a.package.toLowerCase().includes(q));
  $('#apps-count').textContent = S.appsState === 'ok' ? `${list.length} ${tr('个')}${S.mode === 'demo' ? tr(' · 演示数据') : ''}` : '';
  if (S.appsState === 'loading') { ul.innerHTML = tr('<li class="sr-only">正在读取 App 列表…</li>') + '<li class="skel-row" aria-hidden="true"><span class="skel tile"></span><span class="skel-lines"><span class="skel l1"></span><span class="skel l2"></span></span></li>'.repeat(6); return; }
  if (S.appsState === 'error') { ul.innerHTML = `<li class="empty-note err">${esc(S.appsErr)}</li>`; return; }
  if (S.appsState !== 'ok') { ul.innerHTML = tr('<li class="empty-note">打开这一页时会读取已安装的 App。</li>'); return; }
  if (!list.length) { ul.innerHTML = `<li class="empty-note">${q ? `${tr('没有名称或包名含「')}${esc(q)}${tr('」的 App。')}` : $('#app-sys').checked ? tr('没有读到 App。') : tr('没有你自己安装的 App。勾上「包含系统 App」可以看到系统自带的。')}</li>`; return; }
  ul.innerHTML = list.map(a => {
    const meta = appByAny(a.package);
    const tile = meta ? `style="background:${meta.bg};color:${meta.fg}"` : 'style="background:var(--sunken);color:var(--text-2)"';
    return `<li class="app-row"><span class="app-tile" ${tile} aria-hidden="true">${esc(meta ? meta.glyph : a.name.slice(0, 1))}</span>
      <span class="app-text"><span class="app-name od-truncate">${esc(a.name)}</span><span class="app-id od-truncate">${esc(a.package)}</span></span>
      <span class="app-actions"><button type="button" class="btn btn-sm" data-action="launch" data-app="${esc(a.package)}" data-name="${esc(a.name)}" ${lock ? 'disabled' : ''}>${tr('启动')}</button>
      <button type="button" class="btn btn-ghost btn-icon btn-sm" data-action="terminate" data-app="${esc(a.package)}" data-name="${esc(a.name)}" aria-label="${tr('结束「')}${esc(a.name)}${tr('」')}" title="${tr('结束')}" ${lock ? 'disabled' : ''}>${icon('x')}</button></span></li>`;
  }).join('');
}
$('#app-q').addEventListener('input', renderApps);
$('#app-sys').addEventListener('change', loadApps);
async function launchApp(pkg, name) {
  if (guarded()) { nudgeGuard(); return; }
  if (S.mode === 'live') return act('/api/launch_app', { app: pkg });
  show(demoLaunch(appByAny(pkg) || { id: pkg, name }));
}
async function terminateApp(pkg, name) {
  if (guarded()) { nudgeGuard(); return; }
  if (S.mode === 'live') return act('/api/terminate_app', { app: pkg });
  if (foreground() === name) demoOpen('home');
  show(`${tr('已结束「')}${name}${tr('」')}`);
}
async function openUrl() {
  if (guarded()) { nudgeGuard(); return; }
  const inp = $('#url'), url = inp.value.trim();
  if (!url) { show(tr('先填要打开的链接'), 'err'); inp.focus(); return; }
  if (S.mode === 'live') { if ((await act('/api/open_url', { url })).ok) inp.value = ''; return; }
  if (/^https?:\/\//i.test(url)) { D.generic = 'Chrome'; D.genericSub = `${tr('正在打开')} ${url}${tr('（演示画面不加载网页）')}`; demoOpen('generic'); show(`${tr('已用 Chrome 打开')} ${url}`); inp.value = ''; }
  else show(tr('演示模式只模拟 http(s) 链接，App 的深层链接要连上真机才能试'), 'err');
}
$('#url').addEventListener('keydown', ev => { if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); openUrl(); } });

/* ================================================================
 * 元素
 * ================================================================ */
async function loadElements() {
  const epoch = feedEpoch;
  S.elState = 'loading'; renderElements();
  try {
    if (S.mode === 'demo') { await sleep(300); S.elements = demoElements(); }
    else {
      const result = await api('/api/elements?filter=');
      if (epoch !== feedEpoch) return;
      S.elements = result.elements || [];
    }
    S.elState = 'ok';
  } catch (e) { if (epoch !== feedEpoch) return; S.elState = 'error'; S.elErr = String(e.message || e); }
  renderElements();
}
function renderElements() {
  const ul = $('#elements'), q = $('#el-q').value.trim().toLowerCase(), lock = guarded() || (S.mode === 'live' && (!S.serial || S.switching));
  const list = S.elements.map((e, i) => ({ ...e, i })).filter(e => !q || e.label.toLowerCase().includes(q) || e.type.toLowerCase().includes(q));
  $('#el-count').textContent = S.elState === 'ok' ? `${list.length} ${tr('个')}${S.mode === 'demo' ? tr(' · 演示数据') : ''}` : '';
  if (S.elState === 'loading') { ul.innerHTML = tr('<li class="sr-only">正在读取元素…</li>') + '<li class="skel-row no-tile" aria-hidden="true"><span class="skel-lines"><span class="skel l1"></span><span class="skel l2"></span></span></li>'.repeat(6); return; }
  if (S.elState === 'error') { ul.innerHTML = `<li class="empty-note err">${esc(S.elErr)}</li>`; return; }
  if (S.elState === 'stale' || S.elState === 'idle') { ul.innerHTML = `<li class="empty-note">${S.elState === 'stale' ? tr('界面变了，') : ''}${tr('点「读取」列出当前界面上带文字的元素。鼠标移上去会在画面上框出位置。')}</li>`; return; }
  if (!list.length) { ul.innerHTML = `<li class="empty-note">${q ? `${tr('没有含「')}${esc(q)}${tr('」的元素。')}` : tr('当前界面没有带文字的元素。')}</li>`; return; }
  ul.innerHTML = list.map(e => `<li class="el-row" data-el="${e.i}">
      <span class="el-text"><span class="el-label od-truncate">${esc(e.label)}</span><span class="el-meta od-truncate">${esc(e.type)} · ${Math.round(e.x + e.width / 2)}, ${Math.round(e.y + e.height / 2)}</span></span>
      <span class="el-actions"><button type="button" class="btn btn-sm" data-action="tap-el" data-el="${e.i}" ${lock ? 'disabled' : ''}>${tr('点它')}</button></span></li>`).join('');
}
$('#el-q').addEventListener('input', renderElements);
const elList = $('#elements');
elList.addEventListener('pointerover', ev => { const row = ev.target.closest('[data-el]'); if (row) highlight(S.elements[+row.dataset.el]); });
elList.addEventListener('pointerleave', () => highlight(null));
elList.addEventListener('focusin', ev => { const row = ev.target.closest('[data-el]'); if (row) highlight(S.elements[+row.dataset.el]); });
elList.addEventListener('focusout', () => highlight(null));
async function tapElement(i) {
  if (guarded()) { nudgeGuard(); return; }
  const e = S.elements[i]; if (!e) return;
  const same = S.elements.slice(0, i).filter(x => x.label === e.label).length;
  highlight(null);
  if (dims()) drawMark('tap', 'user', { x: round1(e.x + e.width / 2), y: round1(e.y + e.height / 2) });
  if (S.mode === 'live') await act('/api/tap_element', { text: e.label, index: same });
  else {
    const el = $$('[data-label]', demoEl).filter(x => x.dataset.label === e.label)[same];
    show(`${tr('按名字点「')}${e.label}${tr('」：')}${el && el.dataset.act ? demoAct(el.dataset.act) : tr('它不是可点的控件，界面没有变化')}`);
  }
  S.elState = 'stale'; renderElements();
}
async function waitFor() {
  const inp = $('#wait-q'), text = inp.value.trim(), out = $('#wait-result'), btn = $('#wait-btn');
  if (!text) { inp.focus(); out.hidden = false; out.className = 'wait-result t-danger'; out.textContent = tr('先填要等的文字。'); return; }
  btn.disabled = true; btn.textContent = tr('等待中…'); out.hidden = false; out.className = 'wait-result t-muted'; out.textContent = `${tr('等「')}${text}${tr('」出现，最多 5 秒')}…`;
  let ok = false, msg = '';
  try {
    if (S.mode === 'live') { const v = await api('/api/wait_for', { text, timeout: 5 }); ok = !!v.ok; msg = v.message || ''; }
    else {
      const t0 = Date.now();
      while (Date.now() - t0 < 5000) { if (demoElements().some(e => e.label.includes(text) && e.type !== 'TextField')) { ok = true; break; } await sleep(200); }
      msg = ok ? `${tr('「')}${text}${tr('」已经出现（')}${((Date.now() - t0) / 1000).toFixed(1)} ${tr('秒）')}` : `5 ${tr('秒内没有出现「')}${text}${tr('」')}`;
    }
  } catch (e) { msg = String(e.message || e); }
  out.className = `wait-result ${ok ? 't-ok' : 't-danger'}`; out.textContent = msg;
  btn.disabled = false; btn.textContent = tr('等待 5 秒');
}
$('#wait-q').addEventListener('keydown', ev => { if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); waitFor(); } });

function setDevTab(tab) {
  S.devTab = tab;
  ['status', 'apps', 'elements'].forEach(t => {
    $(`#tab-${t}`).setAttribute('aria-selected', String(t === tab));
    $(`#tp-${t}`).hidden = t !== tab;
  });
  if (tab === 'status') renderStatusPanel();
  if (tab === 'apps' && S.appsState === 'idle' && (S.mode === 'demo' || S.serial)) loadApps(); else if (tab === 'apps') renderApps();
  if (tab === 'elements') renderElements();
}

/* ================================================================
 * AI 任务：演示脚本
 * ================================================================ */
