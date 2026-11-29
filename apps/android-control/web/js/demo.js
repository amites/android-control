const APPS = [
  { id: 'clock', name: tr('时钟'), package: 'com.google.android.deskclock', glyph: tr('时'), bg: '#1c1c1e', fg: '#fff' },
  { id: 'calendar', name: tr('日历'), package: 'com.google.android.calendar', glyph: String(new Date().getDate()), bg: '#fff', fg: '#1a73e8' },
  { id: 'photos', name: tr('照片'), package: 'com.google.android.apps.photos', glyph: tr('照'), bg: '#fff', fg: '#ea8600' },
  { id: 'camera', name: tr('相机'), package: 'com.android.camera2', glyph: tr('摄'), bg: '#5f6368', fg: '#fff' },
  { id: 'messages', name: tr('信息'), package: 'com.google.android.apps.messaging', glyph: tr('信'), bg: '#1a73e8', fg: '#fff' },
  { id: 'notes', name: tr('备忘录'), package: 'com.google.android.keep', glyph: tr('记'), bg: '#fbbc04', fg: '#1c1c1e' },
  { id: 'weather', name: tr('天气'), package: 'com.google.android.apps.weather', glyph: tr('晴'), bg: '#2f80ed', fg: '#fff' },
  { id: 'maps', name: tr('地图'), package: 'com.google.android.apps.maps', glyph: tr('图'), bg: '#34a853', fg: '#fff' },
  { id: 'settings', name: tr('设置'), package: 'com.android.settings', glyph: tr('设'), bg: '#5f6368', fg: '#fff' },
  { id: 'playstore', name: 'Play Store', package: 'com.android.vending', glyph: 'P', bg: '#fff', fg: '#01875f' },
  { id: 'files', name: tr('文件'), package: 'com.google.android.documentsui', glyph: tr('文'), bg: '#fff', fg: '#1a73e8' },
  { id: 'wallet', name: tr('钱包'), package: 'com.google.android.apps.walletnfcrel', glyph: tr('钱'), bg: '#1c1c1e', fg: '#fff' }
];
const DOCK = [
  { id: 'phone', name: tr('电话'), package: 'com.google.android.dialer', glyph: tr('话'), bg: '#34a853', fg: '#fff' },
  { id: 'chrome', name: 'Chrome', package: 'com.android.chrome', glyph: 'C', bg: '#fff', fg: '#ea4335' },
  { id: 'mail', name: 'Gmail', package: 'com.google.android.gm', glyph: 'M', bg: '#fff', fg: '#ea4335' },
  { id: 'music', name: tr('音乐'), package: 'com.google.android.apps.youtube.music', glyph: tr('乐'), bg: '#ff0000', fg: '#fff' }
];
const ALL_APPS = [...APPS, ...DOCK];
const appById = id => ALL_APPS.find(a => a.id === id);
const appByAny = s => ALL_APPS.find(a => a.name === s || a.package === s || a.id === s);
const CLOCK_TABS = [['world', tr('世界时钟')], ['alarm', tr('闹钟')], ['stopwatch', tr('秒表')], ['timer', tr('计时器')]];
const ALARMS = [{ time: '07:00', note: tr('工作日'), on: true }, { time: '08:30', note: tr('周末'), on: false }];
const SETTINGS = {
  root: { title: tr('设置'), back: null, groups: [[[tr('网络和互联网'), tr('已连接'), 'set:none'], [tr('已连接的设备'), tr('蓝牙'), 'set:none']], [[tr('系统'), '', 'set:general'], [tr('显示'), '', 'set:none'], [tr('电池'), '', 'set:none'], [tr('安全和隐私'), '', 'set:none']]] },
  general: { title: tr('系统'), back: [tr('设置'), 'set:root'], groups: [[[tr('关于手机'), '', 'set:about'], [tr('系统更新'), '', 'set:none']], [[tr('日期和时间'), '', 'set:none'], [tr('键盘'), '', 'set:none']]] },
  about: { title: tr('关于手机'), back: [tr('系统'), 'set:general'], groups: [[[tr('设备名称'), 'Pixel 8', null], [tr('Android 版本'), '15', null], [tr('型号'), 'Pixel 8', null], [tr('存储空间'), '256 GB', null]]] }
};
/* Where Back goes from each demo screen (anything else: the home screen) */
const DEMO_BACK = { chat: 'messages' };
const DEMO_DEVICES = [
  { serial: '3A281FDH2000K7', name: 'Pixel 8', model: 'Pixel 8', manufacturer: 'Google', android: '15', sdk: 35, family: 'phone', kind: 'phone', w: 412, h: 915 },
  { serial: 'R52W70ABCDE', name: 'Galaxy Tab S9', model: 'SM-X710', manufacturer: 'samsung', android: '14', sdk: 34, family: 'tablet', kind: 'tablet', w: 1280, h: 800 }  // the tablet held landscape
];
let demoDev = DEMO_DEVICES[0];
const DW = () => demoDev.w, DH = () => demoDev.h;
/* "Android 15 (API 35)" */
function osVersion(device) {
  if (!device.android) return '';
  return `Android ${device.android}${device.sdk ? ` (API ${device.sdk})` : ''}`;
}
function deviceOptionLabel(device) {
  const model = device.model;
  if (device.name && model && device.name !== model) return device.name + ' · ' + model;
  return device.name || model || device.serial;
}

const D = {
  screen: 'home', clockTab: 'world', setPage: 'root', generic: '', genericSub: '',
  sw: { running: false, start: 0, acc: 0, laps: [] },
  chats: {
    [tr('妈妈')]: [{ me: false, text: tr('晚上回来吃饭吗？'), t: '18:12' }],
    [tr('王磊')]: [{ me: false, text: tr('明天的评审改到上午十点了'), t: '17:40' }],
    [tr('快递通知')]: [{ me: false, text: tr('您的包裹已到驿站，凭取件码取件'), t: tr('昨天') }]
  },
  chatWho: tr('妈妈'), draft: '', focused: false
};
const swElapsed = () => D.sw.acc + (D.sw.running ? performance.now() - D.sw.start : 0);
function screenName() {
  switch (D.screen) {
    case 'home': return tr('主屏幕');
    case 'lock': return tr('锁定屏幕');
    case 'clock': return `${tr('时钟')} · ${CLOCK_TABS.find(t => t[0] === D.clockTab)[1]}`;
    case 'settings': return D.setPage === 'root' ? tr('设置') : `${tr('设置')} · ${SETTINGS[D.setPage].title}`;
    case 'messages': return tr('信息');
    case 'chat': return `${tr('与「')}${D.chatWho}${tr('」的对话')}`;
    default: return D.generic;
  }
}
function foreground() { return { home: tr('主屏幕'), lock: tr('主屏幕'), clock: tr('时钟'), settings: tr('设置'), messages: tr('信息'), chat: tr('信息') }[D.screen] || D.generic; }

function appTile(a, dock) {
  return `<div class="ph-app" data-act="app:${a.id}" data-label="${esc(a.name)}" data-type="Icon"><div class="ph-icon" style="background:${a.bg};color:${a.fg}">${esc(a.glyph)}</div>${dock ? '' : `<div class="ph-app-name">${esc(a.name)}</div>`}</div>`;
}
const tz = zone => new Date().toLocaleTimeString('zh-CN', { timeZone: zone, hour: '2-digit', minute: '2-digit', hour12: false });
function clockBody() {
  if (D.clockTab === 'stopwatch') {
    const run = D.sw.running;
    const laps = D.sw.laps.map((ms, i) => `<div class="ph-lap" data-label="${tr('计次')} ${i + 1}" data-type="Cell"><span>${tr('计次')} ${i + 1}</span><span>${fmtSw(ms)}</span></div>`).reverse().join('');
    return `<div class="ph-sw"><div class="sw-time" data-label="${tr('秒表时间')}" data-type="StaticText">${fmtSw(swElapsed())}</div>
      <div class="ph-sw-btns"><div class="ph-round gray" data-act="sw:${run ? 'lap' : 'reset'}" data-label="${run ? tr('计次') : tr('复位')}" data-type="Button">${run ? tr('计次') : tr('复位')}</div><div class="ph-round ${run ? 'red' : 'green'}" data-act="sw:toggle" data-label="${run ? tr('停止') : tr('启动')}" data-type="Button">${run ? tr('停止') : tr('启动')}</div></div>
      <div class="ph-laps">${laps}</div></div>`;
  }
  if (D.clockTab === 'world') {
    const rows = [[tr('北京'), 'Asia/Shanghai', tr('今天')], [tr('伦敦'), 'Europe/London', tr('今天，−8 小时')], [tr('纽约'), 'America/New_York', tr('今天，−13 小时')]];
    return `<div class="ph-title" data-label="${tr('世界时钟')}" data-type="StaticText">${tr('世界时钟')}</div>${rows.map(([c, z, sub]) => `<div class="ph-row" data-label="${c}" data-type="Cell"><div class="ph-row-main"><span class="ph-row-sub">${sub}</span><span>${c}</span></div><span class="ph-row-big">${tz(z)}</span></div>`).join('')}`;
  }
  if (D.clockTab === 'alarm') {
    return `<div class="ph-title" data-label="${tr('闹钟')}" data-type="StaticText">${tr('闹钟')}</div>${ALARMS.map(a => `<div class="ph-row${a.on ? '' : ' off'}" data-label="${tr('闹钟')} ${a.time} ${a.note} ${a.on ? tr('开') : tr('关')}" data-type="Cell"><div class="ph-row-main"><span class="ph-row-big">${a.time}</span><span class="ph-row-sub">${tr('闹钟，')}${a.note}</span></div><span class="ph-toggle${a.on ? ' on' : ''}"></span></div>`).join('')}`;
  }
  return `<div class="ph-title" data-label="${tr('计时器')}" data-type="StaticText">${tr('计时器')}</div><div class="sw-time" style="margin-top:80px">05:00</div>
    <div class="ph-sw-btns" style="margin-top:80px"><div class="ph-round gray" data-label="${tr('取消')}" data-type="Button">${tr('取消')}</div><div class="ph-round green" data-act="timer:start" data-label="${tr('启动')}" data-type="Button">${tr('启动')}</div></div>`;
}
function screenHtml() {
  switch (D.screen) {
    case 'home': return `<div class="ph-home"><div class="ph-grid">${APPS.map(a => appTile(a)).join('')}</div><div class="ph-dock">${DOCK.map(a => appTile(a, true)).join('')}</div></div>`;
    case 'lock': { const d = new Date(); return `<div class="ph-lock"><div class="ph-lock-date">${d.toLocaleDateString(LANG === 'en' ? 'en-US' : 'zh-CN', { month: 'long', day: 'numeric', weekday: 'long' })}</div><div class="ph-lock-time">${hhmm(d)}</div><div class="ph-lock-hint" data-label="${tr('向上轻扫以打开')}" data-type="StaticText">${tr('向上轻扫以打开')}</div></div>`; }
    case 'clock': return `<div class="ph-clock"><div class="ph-body">${clockBody()}</div><div class="ph-tabbar">${CLOCK_TABS.map(([k, l]) => `<div class="ph-tab${D.clockTab === k ? ' on' : ''}" data-act="tab:${k}" data-label="${l}" data-type="Button">${l}</div>`).join('')}</div></div>`;
    case 'settings': {
      const pg = SETTINGS[D.setPage];
      return `<div class="ph-set">${pg.back ? `<div class="ph-nav"><span class="ph-back" data-act="${pg.back[1]}" data-label="${pg.back[0]}" data-type="Button">‹ ${pg.back[0]}</span></div>` : ''}<div class="ph-title" data-label="${pg.title}" data-type="StaticText">${pg.title}</div>${pg.groups.map(g => `<div class="ph-group">${g.map(([l, v, act]) => `<div class="ph-cell"${act ? ` data-act="${act}"` : ''} data-label="${l}${v ? ' ' + v : ''}" data-type="Cell"><span>${l}</span><span class="ph-cell-v">${v}${act ? ' ›' : ''}</span></div>`).join('')}</div>`).join('')}</div>`;
    }
    case 'messages': return `<div class="ph-msgs"><div class="ph-title" data-label="${tr('信息')}" data-type="StaticText">${tr('信息')}</div><div class="ph-search" data-label="${tr('搜索')}" data-type="SearchField">${tr('搜索')}</div>${Object.entries(D.chats).map(([who, msgs]) => { const last = msgs[msgs.length - 1]; return `<div class="ph-thread" data-act="open-chat:${esc(who)}" data-label="${esc(who)}" data-type="Cell"><div class="ph-avatar">${esc(who[0])}</div><div class="ph-thread-text"><span class="ph-thread-name">${esc(who)}</span><span class="ph-thread-prev">${esc(last.text)}</span></div><span class="ph-thread-time">${esc(last.t)}</span></div>`; }).join('')}</div>`;
    case 'chat': {
      const msgs = D.chats[D.chatWho] || [], has = D.draft.length > 0;
      return `<div class="ph-chat"><div class="ph-chat-head"><span class="ph-back" data-act="chat:back" data-label="${tr('信息')}" data-type="Button">‹ ${tr('信息')}</span><div class="ph-chat-who"><div class="ph-avatar">${esc(D.chatWho[0])}</div><span>${esc(D.chatWho)}</span></div><span></span></div>
        <div class="ph-chat-body">${msgs.map(m => `<div class="ph-bubble ${m.me ? 'out' : 'in'}" data-label="${esc(m.text)}" data-type="StaticText">${esc(m.text)}</div>`).join('')}</div>
        <div class="ph-chat-input"><div class="ph-field${has ? '' : ' empty'}${D.focused ? ' focus' : ''}" data-act="chat:focus" data-label="${tr('信息')}" data-type="TextField">${has ? esc(D.draft) : tr('短信')}</div><div class="ph-send${has ? '' : ' off'}" data-act="chat:send" data-label="${tr('发送')}" data-type="Button">${tr('发送')}</div></div>
        ${D.focused ? tr('<div class="ph-kb" data-type="Keyboard">键盘</div>') : ''}</div>`;
    }
    default: return `<div class="ph-generic"><div class="ph-title" data-label="${esc(D.generic)}" data-type="StaticText">${esc(D.generic)}</div><p class="ph-generic-sub">${esc(D.genericSub || tr('演示模式没有模拟这个 App。按返回键或主屏幕键回去。'))}</p></div>`;
  }
}
function renderDemo() {
  const tone = ['messages', 'chat', 'generic'].includes(D.screen) ? ' ph--light' : D.screen === 'settings' ? ' ph--gray' : D.screen === 'clock' ? ' ph--black' : '';
  demoEl.className = 'ph' + tone + (demoDev.kind === 'tablet' ? ' ph--tablet' : '');
  demoEl.innerHTML = `<div class="ph-status"><span>${hhmm()}</span><span class="ph-sys"><span>5G</span><span class="ph-batt"></span></span></div><div class="ph-main">${screenHtml()}</div><div class="ph-ind"></div>`;
  if (S.mode === 'demo') {
    if (S.dstatus) { S.dstatus.foreground = foreground(); S.dstatus.locked = D.screen === 'lock'; }
    S.elements = []; S.elState = 'stale'; renderChips(); if (S.devTab === 'status') renderStatusPanel(); if (S.devTab === 'elements') renderElements(); }
}
function demoOpen(screen) { D.screen = screen; if (screen !== 'chat') D.focused = false; renderDemo(); }
function demoLaunch(a) {
  if (a.id === 'clock') { demoOpen('clock'); }
  else if (a.id === 'settings') { D.setPage = 'root'; demoOpen('settings'); }
  else if (a.id === 'messages') { demoOpen('messages'); }
  else { D.generic = a.name; D.genericSub = ''; demoOpen('generic'); }
  return `${tr('打开了「')}${a.name}${tr('」')}`;
}
function demoAct(act) {
  const i = act.indexOf(':'), k = act.slice(0, i), v = act.slice(i + 1);
  switch (k) {
    case 'app': return demoLaunch(appById(v));
    case 'tab': D.clockTab = v; renderDemo(); return `${tr('切到「')}${CLOCK_TABS.find(t => t[0] === v)[1]}${tr('」')}`;
    case 'set': if (v === 'none') return tr('演示模式没有模拟这一页'); D.setPage = v; renderDemo(); return `${tr('进入「')}${SETTINGS[v].title}${tr('」')}`;
    case 'sw':
      if (v === 'toggle') {
        if (D.sw.running) { D.sw.acc = swElapsed(); D.sw.running = false; renderDemo(); return tr('秒表已停止'); }
        D.sw.start = performance.now(); D.sw.running = true; renderDemo(); return tr('秒表开始计时');
      }
      if (v === 'lap') { D.sw.laps.push(swElapsed()); renderDemo(); return `${tr('记了第')} ${D.sw.laps.length} ${tr('次计次')}`; }
      D.sw = { running: false, start: 0, acc: 0, laps: [] }; renderDemo(); return tr('秒表已复位');
    case 'open-chat': D.chatWho = v; D.draft = ''; D.focused = false; demoOpen('chat'); return `${tr('打开了与「')}${v}${tr('」的对话')}`;
    case 'chat':
      if (v === 'back') { demoOpen('messages'); return tr('回到「信息」列表'); }
      if (v === 'focus') { D.focused = true; renderDemo(); return tr('输入框获得焦点，弹出了键盘'); }
      return demoSend();
    case 'timer': return tr('演示模式没有模拟计时器');
  }
  return tr('这里没有可点的东西');
}
function demoSend() {
  if (!D.draft) return tr('输入框是空的，没有发出任何内容');
  (D.chats[D.chatWho] ||= []).push({ me: true, text: D.draft, t: hhmm() });
  const sent = D.draft; D.draft = ''; renderDemo();
  return `${tr('已发送给「')}${D.chatWho}${tr('」：')}${sent}`;
}
function demoType(text, submit) {
  if (!(D.screen === 'chat' && D.focused)) return { ok: false, message: tr('没有弹出键盘：先在画面里点一下输入框。') };
  D.draft += text; renderDemo();
  return submit ? { ok: true, message: demoSend() } : { ok: true, message: `${tr('已输入「')}${text}${tr('」')}` };
}
function demoKey(key) {
  if (key === 'home') { const wasLocked = D.screen === 'lock'; demoOpen('home'); return wasLocked ? tr('已自动解锁，回到主屏幕') : tr('回到主屏幕'); }
  if (key === 'lock') { demoOpen('lock'); return tr('已锁屏'); }
  if (key === 'back') {
    if (D.screen === 'lock') return tr('锁屏时返回键没有作用');
    if (D.screen === 'home') return tr('已经在主屏幕');
    if (D.screen === 'settings' && SETTINGS[D.setPage].back) { D.setPage = SETTINGS[D.setPage].back[1].slice(4); renderDemo(); return `${tr('返回「')}${SETTINGS[D.setPage].title}${tr('」')}`; }
    demoOpen(DEMO_BACK[D.screen] || 'home'); return `${tr('返回「')}${screenName()}${tr('」')}`;
  }
  if (key === 'recents') return tr('最近使用的应用（演示模式没有模拟这个界面）');
  return key === 'volume_up' ? tr('音量加（演示画面没有变化）') : tr('音量减（演示画面没有变化）');
}
setInterval(() => {
  if (S.mode === 'demo' && D.screen === 'clock' && D.clockTab === 'stopwatch' && D.sw.running) {
    const el = $('.sw-time', demoEl); if (el) el.textContent = fmtSw(swElapsed());
  }
}, 50);
function demoElements() {
  const R = demoEl.getBoundingClientRect(), k = R.width / DW() || 0;
  return $$('[data-label]', demoEl).map(e => {
    const r = e.getBoundingClientRect();
    return { type: e.dataset.type || 'StaticText', label: e.dataset.label, x: k ? round1((r.left - R.left) / k) : 0, y: k ? round1((r.top - R.top) / k) : 0, width: k ? round1(r.width / k) : 0, height: k ? round1(r.height / k) : 0 };
  });
}

/* ================================================================
 * Picture geometry
 * ================================================================ */
