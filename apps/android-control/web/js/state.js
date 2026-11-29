const TASK_STATUS = {
  idle: { label: tr('空闲'), tone: 'muted', icon: 'dot' },
  running: { label: tr('执行中'), tone: 'accent', icon: 'loader' },
  paused: { label: tr('已暂停'), tone: 'warn', icon: 'pause' },
  takeover: { label: tr('你在接管'), tone: 'user', icon: 'cursor' },
  waiting: { label: tr('等你确认'), tone: 'warn', icon: 'alert' },
  success: { label: tr('已完成'), tone: 'ok', icon: 'check' },
  failed: { label: tr('没有完成'), tone: 'danger', icon: 'x' },
  stopped: { label: tr('已停止'), tone: 'muted', icon: 'stop' }
};
/* 任务状态的显示；认不出的（新版本服务端多出来的状态）照原样写出来，不至于渲染出错 */
function taskStatus(s) { return TASK_STATUS[s] || { label: String(s ?? ''), tone: 'muted', icon: 'dot' }; }
const STEP_STATUS = {
  running: { label: tr('执行中'), tone: 'accent', icon: 'loader' },
  ok: { label: tr('完成'), tone: 'ok', icon: 'check' },
  error: { label: tr('失败'), tone: 'danger', icon: 'x' },
  waiting: { label: tr('等你确认'), tone: 'warn', icon: 'alert' },
  rejected: { label: tr('已拒绝'), tone: 'muted', icon: 'x' },
  stopped: { label: tr('已中止'), tone: 'muted', icon: 'stop' }
};
const ACTIVE = ['running', 'paused', 'takeover', 'waiting'];
const badge = st => `<span class="badge tone-${st.tone}">${icon(st.icon, st.icon === 'loader' ? 'spin' : '')}<span>${esc(st.label)}</span></span>`;

/* ---------- 元素与状态 ---------- */
const shell = $('#shell'), stage = $('#stage'), frame = $('#frame'), demoEl = $('#demo'), marks = $('#marks'), stageMsg = $('#stage-msg');
const statusEl = $('#status'), promptEl = $('#prompt'), promptErr = $('#prompt-error'), typeEl = $('#type-text');
const turnsEl = $('#turns'), stopDialog = $('#stop-dialog'), deviceEl = $('#device-value');
/* The live picture: the phone's H.264 drawn on the canvas (see video.js), else MJPEG in the img */
const cv = $('#live-v'), cvx = cv.getContext('2d');
const V = { on: false, noDevice: false, retries: 0, retryTimer: 0, codec: '', conf: null, ctrl: null, dec: null, got: false, ts: 0, bytes: 0, rate: null, stream: '', recv: 0, acked: 0, acking: 0, reported: 0 };
const picEl = () => V.on ? cv : live;
const picW = () => V.on ? cv.width : live.naturalWidth;
const picH = () => V.on ? cv.height : live.naturalHeight;

let live = $('#live');
let feedId = '', feedEpoch = 0, retryTimer = 0, infoSequence = 0;
let frameWidth = 0, frameHeight = 0;
const S = {
  mode: 'detecting',            // detecting | live | demo
  display: null, deviceVideo: false, family: 'unknown', stream: 'connecting', rtt: null,
  view: 'agent', devOpen: false, devTab: 'status',
  daemon: null, dstatus: null, statusErr: '',
  devices: [], devicesErr: '',
  apps: [], appsState: 'idle', appsErr: '',
  scope: [], scopeApps: null, scopeAppsFor: '', scopeErr: '',
  elements: [], elState: 'idle', elErr: '',
  tasks: [], expanded: new Set(), seq: 0,
  login: null, readOnly: false,  // the token logged in with {name, role}; a read-only one can only watch
  serial: null, deviceName: '', switching: false,  // the device this page shows: picture, actions and panels follow it
  agents: [], agent: null          // the local AIs (claude / codex) and the one picked
};
const activeTask = () => S.tasks.find(t => ACTIVE.includes(t.status)) || null;
const guarded = () => { const t = activeTask(); return !!t && t.status !== 'takeover'; };

let statusTimer = 0;
function show(text, kind) {
  statusEl.textContent = text;
  statusEl.classList.toggle('err', kind === 'err');
  statusEl.classList.toggle('warn', kind === 'warn');
  clearTimeout(statusTimer);
  statusEl.classList.add('show');
  statusTimer = setTimeout(() => statusEl.classList.remove('show'), kind ? 6000 : 3500);
}

/* ================================================================
 * Demo screen: a simulated phone
 * ================================================================ */
