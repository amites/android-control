function applyInfo(v) {
  const serial = v.serial || null;
  S.login = v.login || null; S.readOnly = S.login?.role === 'view';
  document.documentElement.toggleAttribute('data-readonly', S.readOnly);
  if (S.readOnly) $('#readonly-note').textContent = `${tr('只读登录')}（${S.login.name}）${tr('：能看画面、设备状态和任务，不能操作手机，也不能开始、暂停或确认任务。')}`;
  // scrcpy-server became available (fetched meanwhile): the phone's H.264 is tried again, the MJPEG replaced by it
  const upgrade = !S.deviceVideo && !!v.device_video && S.stream === 'ok' && !V.on && !V.retryTimer;
  if (upgrade) V.noDevice = false;
  S.deviceVideo = !!v.device_video;
  frame.toggleAttribute('data-absent', v.state === 'Absent' && !serial);
  const changed = S.serial !== serial, display = v.display || null;
  if (changed || S.display?.id !== display?.id) {
    cancelGestures();  // queue a release for the original device and view
    T.fails = 0;
    S.rtt = null; S.elements = []; S.elState = 'idle';
    highlight(null); marks.replaceChildren(); hoverDot = null;
    if (changed) {
      S.daemon = null; S.dstatus = null; S.apps = []; S.appsState = 'idle'; appNames.map = null; appNames.loading = false;
      // the H.264 given up on the device before: tried again on this one, not by a retry that would reconnect this
      // one's picture out of turn later
      T.warm = 0; V.noDevice = false; V.retries = 0; clearTimeout(V.retryTimer); V.retryTimer = 0;
    }
  }
  const reconnect = feedId && (changed || S.display?.id !== display?.id);
  S.serial = serial; S.display = display;
  if (changed) { renderManual(); syncSend(); }
  S.family = v.family || 'unknown'; frame.dataset.kind = S.family; S.deviceName = v.device || '';
  S.liveTouch = T.fails < 2 && !!v.live_touch;
  if (reconnect || (upgrade && feedId)) {
    connect();
    loadDeviceState();
    if (changed && S.devTab === 'apps') loadApps();
  } else if (v.feed_open === false && S.stream === 'ok') {
    feedError();
  }
  if (v.warning && !S.infoWarning) show(v.warning, 'err');
  S.infoWarning = v.warning || '';
}
/* No picture: what the daemon's state says is in the way, and what to do about it */
function stageNote() {
  const d = S.daemon, name = d?.device?.name || S.deviceName || tr('设备');
  switch (d?.state || (frame.hasAttribute('data-absent') ? 'Absent' : null)) {
    case 'Absent': return '<span class="idle-heading">' + tr('未连接设备') + '</span>' + tr('用数据线连接 Android 手机或平板，并在开发者选项里打开 USB 调试。');
    case 'NeedsTrust': return `${esc(name)} ${esc(tr('还没允许这台电脑调试：解锁设备，在「允许 USB 调试吗？」里点「允许」。'))}`;
    case 'Offline': return `${esc(name)}${esc(tr('：adb 显示设备离线'))}${d.last_error && d.last_error !== 'offline' ? ` (${esc(d.last_error)})` : ''}${esc(tr('。重新插拔数据线；还不行就在开发者选项里撤销 USB 调试授权，再允许一次。'))}`;
    case 'Preparing':
      // failed before: the reason is shown (the daemon retries by itself)
      if (d.last_error) return `${esc(name)}${esc(tr('：准备设备失败，会自动重试'))}<br><span class="stage-err">${esc(d.last_error)}</span>`;
      return esc(tr('正在准备设备（读取屏幕、准备 scrcpy-server）…'));
    case 'ClaimedElsewhere': return `${esc(name)} ${esc(tr('正由另一个 android-control 实例控制'))}${d.last_error ? `${esc(tr('：'))}<code>${esc(d.last_error)}</code>` : ''}`;
    case 'NeedsSelection': return `${esc(tr('还没选要控制的设备：在上方选一台，或在终端运行'))} <code>android-control select</code>`;
    default: return esc(tr('没有收到设备画面，3 秒后自动重试。'));
  }
}
function showStageNote() {
  if (S.mode !== 'live' || S.stream !== 'error') return;
  const html = stageNote(); if (stageMsg.dataset.note !== html) { stageMsg.innerHTML = html; stageMsg.dataset.note = html; }  // unchanged: not redrawn, so nothing loses focus
  stageMsg.hidden = false;
}
// Opening the popover reads the host's cached report, even when no device is connected.
const updateDialog = $('#updates-dialog'), updateCheck = $('#update-check');
const aboutUpdates = $('#about-updates'), updateCommand = $('#update-command'), copyStatus = $('#update-copy-status');
let updatePoll, readingUpdates = false;
const updateText = (zh, en) => LANG === 'en' ? en : zh;
function newerRelease(r) {
  return r.available_version && ['available', 'brew_check', 'platform_pending', 'manual_only', 'unsupported'].includes(r.availability);
}
function drawUpdateBadge(r) {
  const newer = newerRelease(r);
  $('#update-dot').hidden = !newer;
  const label = tr('关于与更新') + (newer ? updateText(' · 新版本 ', ' · New release ') + r.available_version : '');
  aboutUpdates.title = label;
  aboutUpdates.setAttribute('aria-label', label);
}
function setUpdateCommand(command) {
  if (updateCommand.textContent !== command) {
    copyStatus.textContent = '';
    updateCommand.textContent = command;
  }
  $('#update-command-block').hidden = $('#update-copy').hidden = !command;
}
// The first changelog item is an excerpt. The release page has the full notes.
function updateExcerpt(markdown) {
  const line = markdown.split(/\r?\n/).map(s => s.trim()).find(s => s && !/^#|^---|^<!--/.test(s)) || '';
  return line.replace(/^(?:[-*+] |\d+[.)] )/, '').replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/\*\*|__/g, '').replace(/`([^`]+)`/g, '$1');
}
function drawUpdates(r) {
  const t = updateText, unknown = t('未知', 'Unknown');
  const channels = { managed: t('受管脚本安装', 'Managed installer'), script: t('手动脚本安装', 'Manual installer'),
    development: t('源码构建', 'Source build'), homebrew: 'Homebrew', debian: 'Debian', unknown };
  const states = { development: t('开发构建 · 未绑定发布仓库', 'Development build · No release repository'),
    unchecked: t('尚未检查', 'Not checked yet'), current: t('已是最新版', 'Up to date'),
    ahead: t('当前版本领先于公开稳定版', 'Ahead of the public stable release'),
    available: t('有可用更新', 'Update available'), platform_pending: t('已发布，当前平台安装包准备中', 'Released; waiting for this platform’s package'),
    brew_check: t('请在主机确认 Homebrew 可升级版本', 'Check Homebrew on the host'),
    unsupported: t('当前平台没有发行包', 'No release package for this platform'),
    manual_only: t('此版本需要手动升级', 'Manual upgrade required') };
  const policies = { manual: t('仅手动检查', 'Manual checks'), notify: t('后台检查，不自动安装', 'Check only'),
    'auto-patch': t('空闲时自动安装补丁版', 'Install patches when idle') };
  const newer = newerRelease(r);
  $('#update-version').textContent = newer ? (r.availability === 'available' ? t('可更新至 ', 'Update to ') : t('新版本 ', 'New release ')) + r.available_version : 'Viewer ' + (r.running_version || unknown);
  $('#update-notes').textContent = newer ? updateExcerpt(r.release_notes || '') : '';
  const facts = $('#update-facts'); facts.replaceChildren();
  const row = (label, value) => { const dt = document.createElement('dt'), dd = document.createElement('dd');
    dt.textContent = label; dd.textContent = value; facts.append(dt, dd); };
  row(t('当前 Viewer', 'Running Viewer'), r.running_version || unknown);
  row(t('发布者', 'Publisher'), r.publisher || t('未绑定', 'Unbound'));
  row(t('安装方式', 'Installation'), (channels[r.install_method] || unknown) + (r.pinned ? t(' · 固定版本', ' · pinned') : ''));
  row(t('磁盘 / 守护进程', 'Disk / daemon'), (r.installed_version || unknown) + ' / ' + (r.daemon_version || unknown));
  row(t('更新策略', 'Update policy'), policies[r.policy] || unknown);
  row(t('上次检查成功', 'Last successful check'), r.last_success_at ? new Date(r.last_success_at * 1000).toLocaleString(LANG) : '—');
  if (r.available_version) row(t('公开稳定版', 'Stable release'), r.available_version + (r.published_at ? ' · ' + r.published_at.slice(0,10) : ''));
  const errors = { network: t('无法连接发布仓库', 'Release repository unreachable'), invalid_release: t('发行元数据无效', 'Invalid release metadata'),
    rate_limited: t('请求受限', 'Rate limited'), http_error: t('发布仓库返回错误', 'Release repository returned an error') };
  const failure = errors[r.error_code] || r.error_code || r.check_error;
  const result = failure ? t('检查失败：', 'Check failed: ') + failure : states[r.availability] || unknown;
  if (r.retry_after && r.retry_after * 1000 > Date.now()) row(t('可重试时间', 'Retry after'), new Date(r.retry_after * 1000).toLocaleString(LANG));
  const status = $('#update-result');
  status.textContent = r.checking ? tr('检查中…') : newer && !failure && r.availability === 'available' ? '' : result;
  status.dataset.error = String(Boolean(failure && !r.checking));
  $('#update-guide').textContent = r.guidance || '';
  setUpdateCommand(failure ? '' : r.upgrade_command || '');
  $('#update-copy').title = r.guidance || tr('复制升级命令');
  $('#update-policy').textContent = r.install_method === 'managed' && !r.pinned ?
    t('本机策略：', 'Local policy: ') + 'android-control update policy ' + (r.policy === 'auto-patch' ? 'manual' : 'auto-patch') : '';
  const outcomes = { installed: t('安装成功', 'Installed'), restored: t('升级失败，已恢复旧版本', 'Previous version restored'),
    failed: t('更新失败', 'Update failed'),
    needs_operator: t('等待手动升级', 'Waiting for manual upgrade'),
    busy: t('等待空闲', 'Waiting for idle'), recovery_failed: t('需要手动恢复', 'Recovery needs attention') };
  const last = r.last_update?.status;
  const outcome = last === 'needs_operator' ? t('需手动运行 android-control update', 'Run android-control update manually') : outcomes[last] || last;
  $('#update-outcome').textContent = r.last_update ? [r.last_update.target_version, outcome, r.last_update.detail].filter(Boolean).join(' · ') : '';
  $('#update-mismatch').textContent = [r.installed_version, r.daemon_version].some(v => v && v !== r.running_version) ?
    t('进程版本不同。重新打开 Viewer，重连 MCP 客户端，并按安装渠道重启 daemon。', 'Versions differ. Reopen Viewer, reconnect MCP clients and restart the daemon through its installation channel.') : '';
  const more = $('#update-more');
  const attention = last && last !== 'installed' ? outcomes[last] || last :
    $('#update-mismatch').textContent ? t('版本不一致', 'Version mismatch') : '';
  more.dataset.attention = String(Boolean(attention));
  more.firstElementChild.textContent = attention || tr('版本详情');
  const link = $('#update-release');
  link.hidden = !r.release_url?.startsWith('https://');
  if (link.hidden) link.removeAttribute('href'); else link.href = r.release_url;
  updateCheck.hidden = !r.publisher;
  updateCheck.disabled = r.checking || !r.publisher;
  updateCheck.title = tr(r.checking ? '检查中…' : '检查更新');
  updateCheck.setAttribute('aria-label', updateCheck.title);
  updateCheck.firstElementChild.classList.toggle('spin', r.checking);
}
async function loadUpdates(check = false) {
  if (readingUpdates) return;
  readingUpdates = true;
  clearTimeout(updatePoll);
  updateCheck.disabled = true;
  try {
    if (check) { $('#update-result').textContent = tr('检查中…'); await api('/api/updates/check', {}); }
    const report = await api('/api/updates');
    drawUpdateBadge(report);
    drawUpdates(report);
    if (report.checking && updateDialog.matches(':popover-open')) updatePoll = setTimeout(loadUpdates, 700);
  } catch (e) {
    setUpdateCommand('');
    $('#update-result').textContent = e.message;
    $('#update-result').dataset.error = 'true';
    updateCheck.disabled = updateCheck.hidden;
    updateCheck.firstElementChild.classList.remove('spin');
    updateCheck.title = tr('检查更新');
    updateCheck.setAttribute('aria-label', updateCheck.title);
  } finally {
    readingUpdates = false;
  }
}
function positionUpdates() {
  if (updateDialog.matches(':popover-open')) positionPopover(aboutUpdates, updateDialog, true);
}
function showUpdateDetails(show) {
  $('#update-details').hidden = !show;
  $('#update-more').setAttribute('aria-expanded', String(show));
  positionUpdates();
}
updateDialog.addEventListener('beforetoggle', ev => {
  const opening = ev.newState === 'open';
  aboutUpdates.setAttribute('aria-expanded', String(opening));
  if (!opening) { clearTimeout(updatePoll); return; }
  copyStatus.textContent = '';
  showUpdateDetails(false);
  updateDialog.scrollTop = 0;
  requestAnimationFrame(positionUpdates);
  loadUpdates();
});
$('#update-more').addEventListener('click', () => showUpdateDetails($('#update-details').hidden));
new ResizeObserver(positionUpdates).observe(updateDialog);
new ResizeObserver(positionUpdates).observe($('#pane-agent'));
window.addEventListener('resize', positionUpdates);
$('#update-copy').addEventListener('click', async () => {
  const command = updateCommand.textContent;
  if (!command) return;
  try {
    await navigator.clipboard.writeText(command);
    copyStatus.textContent = tr('已复制');
  } catch {
    const range = document.createRange(), selection = window.getSelection();
    showUpdateDetails(true);
    range.selectNodeContents(updateCommand);
    selection.removeAllRanges();
    selection.addRange(range);
    let copied = false;
    try { copied = document.execCommand('copy'); } catch { /* The command stays selected for manual copy. */ }
    copyStatus.textContent = tr(copied ? '已复制' : '请选中命令并手动复制。');
  }
});
updateCheck.addEventListener('click', () => loadUpdates(true));
// Refresh the host's cached report without initiating a release check.
const refreshVisibleUpdates = () => { if (!document.hidden) loadUpdates(); };
refreshVisibleUpdates();
setInterval(refreshVisibleUpdates, 60000);
document.addEventListener('visibilitychange', refreshVisibleUpdates);

let tasksAskedAt = 0;
async function loadInfo() {
  const seq = ++infoSequence, epoch = feedEpoch;
  try {
    // at most every 3 s as when it had a poll of its own (the list is about 10 KB with 50 tasks)
    const tasks = wantsTasks() && Date.now() - tasksAskedAt >= 3000;
    if (tasks) tasksAskedAt = Date.now();
    const r = await fetch('/api/info?feed=' + encodeURIComponent(feedId) + (tasks ? '&tasks=1' : ''), { headers: { 'X-Actl-Lang': LANG }, signal: AbortSignal.timeout(4800) });
    if (loggedOut(r) || !r.ok) throw new Error('offline');
    const v = await r.json();
    if (seq === infoSequence && epoch === feedEpoch) applyInfo(v);
    if (tasks && Array.isArray(v.tasks)) adoptTask(v.tasks);
  } catch {
    if (seq === infoSequence && epoch === feedEpoch) feedError();
  }
}
/* 按需共享状态流（SSE）：开启且处于前台时由服务端统一采样并去重推送；断开或切后台时回退原有轮询 */
let stateEvents = null, stateEventsOpen = false;
function stopStateEvents() {
  stateEventsOpen = false;
  if (stateEvents) { try { stateEvents.close(); } catch {} stateEvents = null; }
}
function startStateEvents() {
  if (S.mode !== 'live' || document.hidden || typeof EventSource !== 'function' || stateEvents) return;
  const es = new EventSource('/api/events');
  stateEvents = es;
  const parse = e => { try { return JSON.parse(e.data); } catch { return null; } };
  es.addEventListener('open', () => { if (stateEvents === es) stateEventsOpen = true; });
  es.addEventListener('error', () => { if (stateEvents === es) stateEventsOpen = false; });
  es.addEventListener('info', e => {
    if (stateEvents !== es) return;
    stateEventsOpen = true;
    const v = parse(e); if (v) applyInfo(v);
  });
  es.addEventListener('daemon', e => {
    if (stateEvents !== es) return;
    const v = parse(e); if (v) applyDaemonState(v);
  });
  es.addEventListener('status', e => {
    if (stateEvents !== es) return;
    const v = parse(e); if (v) applyStatusState(v);
  });
  es.addEventListener('tasks', e => {
    if (stateEvents !== es) return;
    const v = parse(e); if (Array.isArray(v) && wantsTasks()) adoptTask(v);
  });
}
/* 标签页在后台时不问（看不见的页面不用跟）；SSE 正常连通时由服务端推送，不再重复轮询 */
async function pollInfo() {
  if (!document.hidden && !stateEventsOpen) await loadInfo();
  setTimeout(pollInfo, 2000);
}
