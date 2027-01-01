// eef workbench: a dashboard module. It uses only the public API, like any
// other client. PAGES and BLOCKS are the only lists of what it shows, and
// other modules' pages and blocks join them (docs/MODULE-PAGES.md).
import {MAIN, $, LOGO, LOGO_MIDDLE, MAP_WIDTH, WAYS, ago, answerText, beakLine, busyWord, chartRuns, chatList, dataText, diskText, flockGroups, forget, get, gib, h, isNotice, jobBad, jobTitle, paramsText, differs, inherited, jobState, limitOf, linePath, mayDiffers, mayInherit, linkWord, listed, mapHeight, mapSpots, matchItems, modulePlan,
  moduleOn, moduleViews, morph, morphChildren, moveIn, niceTop, parseRoute, partOf, percent, placedOn, plural, post, presetWith, readLayout, routeTo, roleId, send, speedText, standsBy, store, stored, svg, toast, tookText, useOf, usesOf, words, commandDiffers, commandInherit, commandsOf} from './lib.js';

const SPAN_MS = 15 * 60 * 1000, REFRESH_MS = 2000;
const state = {status: null, nodes: null, graphs: [], ui: null, groups: null, ratings: null, catalogue: null, feed: [], eventSeq: null, updates: null,
  route: parseRoute(location.hash), failures: 0, lastOk: null, editing: false, jobFilter: 'all', log: null, logKind: 'all', settingsFor: 'network', naming: null, card: null, pings: new Map(), set: {}, restart: false, roles: null, role: 'everyone',
  models: new Map(), modules: new Map(), working: new Map(), note: null, chat: null, talk: 'everyone', messages: {}, invites: null, roleTab: 'display', drag: null, dragOver: null, shows: [], shown: null};

// ---- what the coordinator said
const devices = () => state.status?.world?.devices ?? [];
const online = () => devices().filter(d => d.connected);
const device = id => devices().find(d => d.node_id === id);
// A node's address uses its name; its id when another node has that name.
const nodeLink = id => { const name = device(id)?.name; return routeTo('nodes', name && !device(name) && devices().filter(d => d.name === name).length === 1 ? name : id); };
// 0.5.0-alpha.9 is older than 0.5.0-alpha.10, and that is older than 0.5.0.
const older = (a, b) => { const [x, y] = [a, b].map(v => { const [n, pre] = v.split('-'); return [...n.split('.'), pre ? 0 : 1, ...(pre?.split('.').slice(1) ?? [])].map(Number); });
  for (let i = 0; i < Math.max(x.length, y.length); i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) < (y[i] ?? 0);
  return false; };
// The coordinator's version, when this node has an older one.
const behind = d => { const own = state.status?.update?.current_version, has = d.telemetry?.version; return !MAIN && own && has && older(has, own) ? own : null; };
const nameOf = id => device(id)?.name || id?.replace(/^device-([0-9a-f]{8})-[0-9a-f-]{27}$/, 'node $1') || 'a node';
const about = id => (state.nodes?.nodes ?? []).find(n => n.node_id === id) ?? {};
const isHub = d => { const pc = state.status?.coordinator?.pc; return Boolean(pc) && (d.specs?.hostname === pc || d.node_name === pc || d.name === pc); };
const colour = id => `var(--c${Math.max(0, [...devices()].sort((a, b) => isHub(b) - isHub(a) || a.node_id.localeCompare(b.node_id)).findIndex(d => d.node_id === id)) % 8})`;
const views = () => moduleViews(state.ui);
const jobs = () => state.graphs.filter(g => !isNotice(g)).sort((a, b) => b.created_ms - a.created_ms);
const runningOn = id => jobs().filter(g => g.status === 'running').flatMap(g => (g.parts ?? []).filter(p => p.status === 'running' && placedOn(p) === id).map(p => ({job: g.graph_id, part: p.part_id})));
const usedWord = d => busyWord(about(d.node_id).busy_reasons);
const nodeState = d => [isHub(d) ? 'Coordinator' : null, goes(d) ?? (!d.connected ? 'offline' : about(d.node_id).busy ? usedWord(d) : 'free'), about(d.node_id).trust === 'borrowed' ? 'borrowed' : null].filter(Boolean).join(', ').replace(/^./, c => c.toUpperCase());
const history = (id, at) => (about(id).history ?? []).filter(p => Array.isArray(p) && Number.isFinite(p[at])).map(p => [p[0], p[at]]);
const asked = r => [r, r?.data, r?.result].some(x => x?.prompt_required);
const told = (r, text) => toast(asked(r) ? 'Asked the person at that node. It happens only if they accept within 15 minutes.' : text);
const when = ms => new Date(ms).toLocaleString([], {day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false});
const clock = ms => new Date(ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', hour12: false});

// ---- shared pieces
const ACT = {};
const btn = (text, act, props = {}, kind = '') => h('button', {type: 'button', class: `btn ${kind}`.trim(), 'data-do': act, ...props}, text);
const options = (list, now) => list.map(([v, text]) => h('option', {value: v, selected: String(v) === String(now ?? '')}, text));
const section = (title, ...body) => h('section', {'data-key': `s-${title}`}, h('h2', null, title), body);
const none = text => h('p', {class: 'soft'}, text);
const elsewhere = () => standsBy(devices(), state.chat);
const noNode = text => none(spareSince[0] === 'replaced' ? 'Your nodes are with another coordinator now.' : elsewhere() ? 'This PC is connected. Your nodes are with the main coordinator, so they show on the dashboard of that PC. The coordinator here is the backup and steps in when the main one is off. Chat and the apps in the menu work here as usual.' : text);
const table = (heads, rows, empty) => rows.length ? h('div', {class: 'scroll'}, h('table', null, h('thead', null, h('tr', null, heads.map(t => h('th', {scope: 'col'}, t)))), h('tbody', null, rows))) : none(empty);
const rowLink = (href, text, under) => h('th', {scope: 'row'}, h('a', {href}, text), under ? h('small', null, under) : null);
const facts = list => h('ul', {class: 'list facts'}, list.filter(([, v]) => v !== null && v !== undefined && v !== '').map(([k, v]) => h('li', {'data-key': k}, h('span', null, k), h('span', null, v))));
// One plot: lines over the last 15 minutes on one scale. The pointer shows
// every line's value at that moment.
const STATS = [['CPU', 1, 'cpu'], ['GPU', 3, 'gpu'], ['Memory', 2, 'memory']];
const plots = new Map();
function plot(key, label, lines, {tall = false, top = 100, unit = '%'} = {}) {
  const w = 500, height = 120, now = Date.now();
  lines = lines.filter(l => l.points.length);
  plots.set(key, {lines, unit});
  return h('div', {class: `plot${tall ? ' tall' : ''}`, 'data-plot': key}, svg('svg', {viewBox: `0 0 ${w} ${height}`, preserveAspectRatio: 'none', role: 'img', class: 'chart', 'aria-label': `${label} over the last 15 minutes${lines.length ? '' : ': no readings yet'}`},
    svg('path', {class: 'rule', d: `M0 ${height}H${w}M0 ${height / 2}H${w}M0 0H${w}`}), ...lines.map(l => svg('path', {class: `trace ${l.is}`, d: linePath(chartRuns(l.points.map(([ms, v]) => [ms, v === null ? null : v / top * 100]), w, height, now, SPAN_MS))}))),
    tall ? [h('small', {class: 'top'}, `${top}${unit}`), h('small', {class: 'half'}, `${top / 2}${unit}`), h('small', {class: 'between'}, h('span', null, '15 min ago'), h('span', null, 'now'))] : null);
}
const useChart = (d, tall) => plot(`use-${d.node_id}`, `CPU, GPU and memory use of ${d.name}`, STATS.map(([name, at, is]) => ({name, is, points: history(d.node_id, at)})), {tall});
// The coordinator keeps the pings; an older one tells only the latest, so
// this page remembers those while it is open.
const pings = id => about(id).link_history ?? state.pings.get(id) ?? [];
function notePings() {
  for (const d of online()) {
    const n = about(d.node_id), kept = state.pings.get(d.node_id) ?? [];
    if (n.link_history || !n.link || Date.now() - (kept.at(-1)?.[0] ?? 0) < 9500) continue;
    state.pings.set(d.node_id, [...kept, [Date.now(), n.link.last_rtt_ms]].slice(-90));
  }
}
const pingChart = d => h('div', {class: 'panel stack', 'data-key': d.node_id}, h('div', {class: 'between'}, h('strong', null, d.name), h('span', {class: 'soft'}, linkText(d))), plot(`ping-${d.node_id}`, `Ping to ${d.name}`, [{name: 'Ping', is: 'cpu', points: pings(d.node_id)}], {tall: true, top: niceTop(pings(d.node_id).map(p => p[1])), unit: ' ms'}));
const tip = h('div', {id: 'tip', hidden: true});
document.body.append(tip);
addEventListener('pointermove', e => {
  const el = e.target.closest?.('[data-plot]'), of = el && plots.get(el.dataset.plot);
  tip.hidden = !of?.lines.length;
  if (tip.hidden) return;
  const box = el.firstChild.getBoundingClientRect(), want = Date.now() - (1 - Math.max(0, Math.min(1, (e.clientX - box.left) / box.width))) * SPAN_MS;
  const near = of.lines.map(l => [l, l.points.reduce((a, b) => Math.abs(b[0] - want) < Math.abs(a[0] - want) ? b : a)]).filter(([, p]) => Math.abs(p[0] - want) < 30000);
  tip.hidden = !near.length;
  if (tip.hidden) return;
  tip.replaceChildren(h('small', null, clock(near[0][1][0])), ...near.map(([l, [, v]]) => h('span', {class: 'row'}, h('i', {class: `swatch ${l.is}`}), h('b', null, v === null ? 'lost' : `${Math.round(v * 10) / 10}${of.unit}`), h('span', {class: 'soft'}, l.name))));
  tip.style.left = `${Math.min(e.clientX + 14, innerWidth - tip.offsetWidth - 8)}px`;
  tip.style.top = `${Math.max(8, box.top - tip.offsetHeight + 24)}px`;
}, {passive: true});
const figure = (value, name, is) => value === '–' ? null : h('span', null, h('b', null, value), h('span', {class: 'soft'}, is ? h('i', {class: `swatch ${is}`}) : null, name));
const mainFigures = d => { const u = useOf(d); return STATS.map(([name, , is]) => figure(percent(u[is]), name, is)); };
// A job named only by the moment it began is called by what it does.
const titled = g => { const p = g.parts?.[0]; return !g.asked && p && /-\d{10,}$/.test(g.graph_id) ? `${p.capability === 'llm.infer' ? 'Ask a model' : CAN[p.capability] ?? p.capability} on ${nameOf(placedOn(p))}` : jobTitle(g); };
const jobRows = list => list.map(g => {
  const parts = g.parts ?? [], done = parts.filter(p => p.status === 'succeeded').length, by = g.asked ? g.asked.why || called(g.asked.module_id) : null, took = tookText(g, Date.now()), on = [...new Set(parts.map(p => nameOf(placedOn(p))))];
  return h('tr', {'data-key': g.graph_id}, rowLink(routeTo('jobs', g.graph_id), titled(g), [by, on.length > 1 ? `On ${listed(on)}` : null].filter(Boolean).join('. ')),
    h('td', {class: jobBad(g.status) ? 'warn' : null}, jobState(g.status), parts.length > 1 ? h('small', null, `${done} of ${parts.length} parts done`) : null, g.status === 'running' ? btn('Stop', 'stop', {'data-id': g.graph_id}, 'slim') : null),
    h('td', null, when(g.created_ms), g.approved_ms && took !== '0 s' ? h('small', null, `took ${took}`) : null));
});
const JOB_HEADS = ['What', 'State', 'Started'];
const frame = (v, node) => h('iframe', {class: 'frame', 'data-key': v.key, 'data-module': v.module, src: `${v.src}${node ? `#node=${encodeURIComponent(node)}` : ''}`, title: v.title, sandbox: 'allow-scripts', referrerpolicy: 'no-referrer'});

// ---- blocks: what Home and each node's page can hold
// {title, places, width of 6, build(node)}. The owner picks and orders them.
const BLOCKS = {
  nodes: {title: 'Nodes', places: ['home'], width: 6, build: () => devices().length ? h('div', {class: 'cards'}, devices().map(d => h('a', {class: `card${d.connected ? '' : ' away'}`, href: nodeLink(d.node_id), 'data-key': d.node_id},
    h('div', {class: 'between'}, h('h2', null, d.name || d.node_id), h('span', {class: 'soft'}, nodeState(d))), useChart(d),
    h('div', {class: 'figures'}, d.connected ? mainFigures(d) : h('span', {class: 'soft'}, `Last heard ${ago(d.last_seen_ms, Date.now())}`))))) : noNode('No node has joined yet. Add one from the Network page.')},
  jobs: {title: 'Activity', places: ['home'], width: 6, build: () => table(JOB_HEADS, jobRows(jobs().slice(0, 6)), 'Nothing yet. What eve and your apps do on your nodes shows here.')},
  waiting: {title: 'Waiting for you', places: ['home'], width: 6, build: () => { const list = waiting(); return list.length ? h('ul', {class: 'cards'}, list.map(w => h('li', {class: 'panel stack', 'data-key': w.key}, h('strong', null, w.title), h('span', {class: 'soft'}, w.text), w.act))) : none('Nothing needs you right now.'); }},
  activity: {title: 'Activity', places: ['home'], width: 3, build: () => feed(state.feed.slice(-8).reverse())},
  models: {title: 'Models', places: ['home'], width: 3, build: () => { const list = [...new Set((state.status?.models ?? []).map(m => m.model_id))]; return list.length ? facts(list.slice(0, 8).map(id => [id, listed((state.status.models).filter(m => m.model_id === id).map(m => `${nameOf(m.node_id)}${m.status === 'loaded' ? ', loaded' : ''}`))])) : none('No node offers a model yet.'); }},
  links: {title: 'Links', places: ['home'], width: 3, build: () => { const others = devices().filter(d => !isHub(d)); return others.length ? facts(others.map(d => [d.name, linkText(d)])) : none('No other node has joined.'); }},
  use: {title: 'Use now', places: ['node'], width: 6, build: d => { const u = useOf(d); return h('div', {class: 'panel stack'}, d.connected ? h('div', {class: 'figures big'}, mainFigures(d),
    u.vram ? figure(`${u.vram[0].toFixed(1)} of ${u.vram[1].toFixed(0)} GB`, 'Video memory') : null, u.temp === null ? null : figure(`${Math.round(u.temp)} °C`, 'GPU temperature')) : h('div', {class: 'stack'}, none(`Offline. Last heard ${ago(d.last_seen_ms, Date.now())}${u.cpu === null ? '.' : ', with:'}`), u.cpu === null ? null : h('div', {class: 'figures big away'}, mainFigures(d), u.temp === null ? null : figure(`${Math.round(u.temp)} °C`, 'GPU temperature'))), d.connected ? useChart(d, true) : null); }},
  working: {title: 'Working on', places: ['node'], width: 3, build: d => { const list = runningOn(d.node_id); return list.length ? h('ul', {class: 'list'}, list.map(r => h('li', null, h('a', {href: routeTo('jobs', r.job)}, r.job), h('span', null, r.part)))) : none('Nothing right now.'); }},
  offers: {title: 'What it offers', places: ['node'], width: 3, build: d => { const list = (d.capabilities ?? []).filter(c => !/^(pipeline|node|system)\./.test(c)); return list.length ? h('ul', {class: 'list'}, list.map(c => h('li', {'data-key': c}, h('span', {title: offeredBy(c)}, CAN[c] ?? c)))) : none('It has not reported anything.'); }},
  hardware: {title: 'About this node', places: ['node'], width: 3, build: d => { const t = d.telemetry ?? {}, s = d.specs ?? {}, busy = state.updating === d.node_id; return h('div', {class: 'stack'}, facts([['System', words(s.platform).replace(/^./, c => c.toUpperCase())], ['Processor', s.cpu_name?.trim() ? `${s.cpu_name.trim()}, ${s.cpu_cores} threads` : null], ['Graphics', (t.gpus?.gpus ?? []).map(g => g.name).join(', ') || s.gpu_model],
    ['Memory', t.ram_total_bytes ? `${gib(t.ram_used_bytes)} of ${gib(t.ram_total_bytes)}` : null], ['Disk free', diskText(t)], ['Displays', (t.displays ?? []).map(x => `${x.bounds?.width}×${x.bounds?.height}`).join(', ')], ['Link', linkText(d)], ['Strength', strength(d.node_id)], ['eefn version', t.version], ['Bypass everything', t.bypass === true ? 'on' : t.bypass === false ? 'off' : null], ['Online since', d.connected && d.connected_since_ms ? when(d.connected_since_ms) : null]]),
    d.connected ? h('div', null, btn(busy ? 'Updating…' : behind(d) ? `Update to ${behind(d)}` : 'Look for an update', 'node-update', {'data-id': d.node_id, 'data-version': behind(d), disabled: Boolean(state.updating)})) : null); }},
  data: {title: 'Data use this month', places: ['node'], width: 3, build: d => { const list = usesOf(about(d.node_id).traffic?.month); return list.length ? facts(list.map(([use, b]) => [use, dataText(b)])) : none('Nothing yet.'); }},
  limits: {title: 'When it counts as in use', places: ['node'], width: 3, build: d => limits(d)},
  nodeModels: {title: 'Models here', places: ['node'], width: 3, build: d => { const list = (state.status?.models ?? []).filter(m => m.node_id === d.node_id); return list.length ? facts(list.map(m => [m.model_id, m.status === 'loaded' ? 'loaded' : 'on disk'])) : none('None. Add one on the node itself, on its Models page.'); }},
};
const USUAL = {home: ['waiting', 'nodes', 'jobs'], node: ['use', 'hardware', 'offers', 'working', 'data', 'nodeModels', 'limits']};
const CAN = {'llm.infer': 'Run text models', 'vlm.analyze': 'Understand pictures', filesystem: 'Files', 'process.exec': 'Run programs', 'application.control': 'Control apps', launch_application: 'Open apps', 'http.request': 'Web requests', 'stt.transcribe': 'Speech to text',
  'network.wol': 'Wake other nodes', 'audio.capture': 'Microphone', 'audio.play': 'Speakers', 'tts.speak': 'Speak', 'camera.capture': 'Camera', 'screen.capture': 'Screen', 'input.control': 'Mouse and keyboard', 'notify.show': 'Show notices', 'chat.message': 'Chat', 'system.info': 'Node information', 'system.ping': 'Check that it answers', 'pipeline.run': 'Run steps'};
// eef's own modules by a plain name; others by the last part of their id.
const NAMES = {'eef.chat': 'Chat', 'eef.connect': 'Connect helper', 'eef.cuda-runtime': 'NVIDIA libraries', 'eef.input': 'Mouse and keyboard', 'eef.llamacpp': 'llama.cpp', 'eef.llamacpp-cuda': 'llama.cpp for NVIDIA', 'eef.llamacpp-vulkan': 'llama.cpp for most graphics cards', 'eef.media': 'Camera, sound and screen', 'eef.python': 'Python'};
const moduleName = id => NAMES[id] ?? state.shows.find(p => p.module === id)?.title ?? id.split('.').pop();
const offeredBy = c => { const m = (state.catalogue ?? []).find(m => (m.capabilities ?? []).includes(c)); return m ? moduleName(m.id) : 'built in'; };
const strength = id => { const r = (state.ratings?.nodes ?? []).find(x => x.node_id === id); return r?.tier ? {high: 'Strong', mid: 'Medium', low: 'Light'}[r.tier] : null; };
function linkText(d) {
  if (isHub(d)) return 'this is the coordinator';
  const l = about(d.node_id).link;
  return [linkWord(l, d.connected), d.connected && Number.isFinite(l?.rtt_ms) ? `${Math.round(l.rtt_ms * 10) / 10} ms` : null, d.connected && l?.loss_percent > 0 ? `${l.loss_percent}% lost` : null].filter(Boolean).join(', ');
}
function limits(d) {
  const u = d.telemetry?.local_usage, l = u?.limits;
  if (!l) return none('It has not reported its limits.');
  const row = (name, v, limit) => Number.isFinite(v) ? h('div', {class: 'meter'}, h('span', null, name), h('div', {class: 'bar'}, h('i', {class: limit > 0 && v >= limit ? 'over' : null, vars: {width: `${Math.min(100, v)}%`}}), limit > 0 ? h('b', {vars: {left: `${Math.min(100, limit)}%`}}) : null), h('span', {class: 'soft'}, percent(v))) : null;
  return h('div', {class: 'stack'}, row('CPU', u.cpu_percent, l.cpu_percent), row('GPU', u.gpu_percent, l.gpu_percent), row('Memory', u.ram_percent, l.ram_percent), h('p', {class: 'soft small'}, l.enabled !== false && [l.cpu_percent, l.gpu_percent, l.ram_percent, l.vram_mb].some(v => v > 0) ? 'The line marks where other programs’ use makes eef leave this PC alone.' : 'Use by other programs never makes it count as in use.'));
}
// A job that waits for a yes: who asks, all it would do, and the two answers.
// A module by the title of its page, as people know it.
const called = module => (state.shows ?? []).find(p => p.module === module)?.title || module;
const askedBy = g => g.asked ? `${called(g.asked.module_id)} on ${nameOf(g.asked.node_id)} asks${g.asked.why ? `: ${g.asked.why}` : '.'}` : 'It runs only if you allow it.';
const wouldDo = g => h('div', {class: 'stack'}, (g.parts ?? []).map(p => h('div', {'data-key': p.part_id}, h('div', null, `${CAN[p.capability] ?? p.capability} (${words(p.action)}) on ${nameOf(p.node_id)}`), paramsText(p.params) ? h('pre', {class: 'answer'}, paramsText(p.params)) : null)));
// On Home a question to a model is shown as the question; its page has the rest.
const inShort = g => { const [p, more] = g.parts ?? [], list = p?.params?.messages; return !more && p?.capability === 'llm.infer' && Array.isArray(list) && list.every(m => typeof m.content === 'string') ? h('p', {class: 'answer'}, list.map(m => m.role === 'user' ? m.content : `${m.role}: ${m.content}`).join('\n')) : wouldDo(g); };
const yesOrNo = g => h('div', {class: 'row'}, btn('Allow once', 'job-yes', {'data-id': g.graph_id}, 'main'), btn('Don’t allow', 'job-no', {'data-id': g.graph_id}));
ACT['job-yes'] = async el => { await graph({operation: 'approve', graph: el.dataset.id}); toast('Allowed. It starts now.'); };
ACT['job-no'] = async el => { await graph({operation: 'withdraw', graph: el.dataset.id}); toast('Not allowed. Nothing was done.'); if (location.hash.includes(el.dataset.id)) location.hash = '#jobs'; };
function waiting() {
  const out = jobs().filter(g => g.status === 'proposed').map(g => ({key: g.graph_id, title: titled(g), text: `${askedBy(g)} Asked ${when(g.created_ms)}.`, act: h('div', {class: 'stack'}, inShort(g), h('div', {class: 'row'}, yesOrNo(g), h('a', {href: routeTo('jobs', g.graph_id)}, 'All details')))}));
  const u = state.status?.update;
  if (u?.update_available) out.push({key: 'update', title: `eef ${u.latest_version} is ready`, text: `You have ${u.current_version}.`, act: h('a', {class: 'btn', href: '#settings/general'}, 'See it')});
  if (state.status?.coordinator?.offered) out.push({key: 'offered', title: 'This PC can become the main coordinator', text: `${state.status.coordinator.offered.main} wants to hand this network over to it.`, act: h('a', {class: 'btn main slim', href: '#settings/general'}, 'Look at it')});
  if (state.status?.coordinator?.firewall_blocks) out.push({key: 'firewall', title: 'Windows keeps other PCs out', text: `The firewall on ${state.status.coordinator.pc ?? 'this PC'} blocks eef, so nodes may not connect.`, act: h('details', null, h('summary', null, 'How to allow it'), h('ol', null, ['On that PC, open Start and type “Allow an app through Windows Firewall”.', 'Press “Change settings”.', 'Tick every eef.exe in the list, for the networks you use. Radmin VPN and most Wi-Fi outside your home count as public.', 'Press OK. This message goes away within a minute.'].map((t, i) => h('li', null, `${i + 1}. ${t}`))))});
  if (u?.restart_required) out.push({key: 'restart', title: 'Restart eef', text: 'An update is installed and starts with the next restart.', act: btn('Restart', 'restart')});
  for (const d of devices().filter(x => about(x.node_id).trust === undefined && x.connected && state.nodes)) out.push({key: d.node_id, title: d.name, text: 'A new node. Say on its page whether it is yours or borrowed.', act: h('a', {class: 'btn', href: nodeLink(d.node_id)}, 'Open it')});
  return out;
}
const feed = list => list.length ? h('ol', {class: 'feed'}, list.map(([ms, text]) => h('li', null, h('time', null, clock(ms)), h('span', null, text)))) : none('Nothing yet.');

// A place (Home, or every node's page) and the blocks its owner chose.
const layoutKey = place => `eef.workbench.${place}`;
const layout = place => readLayout(stored(layoutKey(place), null), USUAL[place]);
function blockOf(key) {
  if (BLOCKS[key]) return BLOCKS[key];
  const v = views().blocks.find(b => b.key === key);
  return v ? {title: v.title, places: ['home', 'node'], width: 3, from: v.module, build: d => frame(v, d?.node_id)} : null;
}
function blocks(place, d) {
  const shown = layout(place), edit = state.editing;
  const all = [...Object.entries(BLOCKS).filter(([, b]) => b.places.includes(place)).map(([k, b]) => [k, b.title]), ...views().blocks.map(b => [b.key, `${b.title} (${b.module})`])], left = all.filter(([k]) => !shown.includes(k));
  const items = shown.map((key, i) => {
    const b = blockOf(key);
    if (key === 'waiting' && !edit && !waiting().length) return null;
    if (!b) return edit ? h('section', {class: 'edit', 'data-key': key}, h('div', {class: 'tools'}, h('b', null, `${key.split(':')[1] ?? key} is not installed now`), btn('Remove', 'block-off', {'data-place': place, 'data-id': key}, 'slim'))) : null;
    return h('section', {class: `w${b.width}${edit ? ' edit' : ''}`, 'data-key': key, 'aria-label': b.title}, edit ? h('div', {class: 'tools'}, h('b', null, b.title), btn('Earlier', 'block-move', {'data-place': place, 'data-id': key, 'data-by': -1, disabled: i === 0}, 'slim'),
      btn('Later', 'block-move', {'data-place': place, 'data-id': key, 'data-by': 1, disabled: i === shown.length - 1}, 'slim'), btn('Remove', 'block-off', {'data-place': place, 'data-id': key}, 'slim')) : key === 'nodes' ? null : h('h2', null, b.title), b.build(d));
  });
  return h('div', {class: 'page'}, edit ? h('div', {class: 'panel row', 'data-key': 'edit'}, h('strong', null, place === 'home' ? 'Arrange Home' : 'Arrange every node’s page'),
    left.length ? h('select', {'data-on': 'block-add', 'data-place': place, 'aria-label': 'Add a block'}, options([['', 'Add a block…'], ...left], '')) : none('Everything is on the page.'), btn('Put it back as it was', 'block-reset', {'data-place': place}), btn('Done', 'edit', {}, 'main')) : null,
  h('div', {class: `blocks on-${place}`, 'data-key': 'blocks'}, items.some(Boolean) ? items : none('Nothing is on this page. Press Arrange to add blocks.')));
}
const setLayout = (place, list) => { store(layoutKey(place), list); render(); };
ACT.edit = () => { state.editing = !state.editing; render(); };
ACT['block-off'] = el => setLayout(el.dataset.place, layout(el.dataset.place).filter(k => k !== el.dataset.id));
ACT['block-move'] = el => setLayout(el.dataset.place, moveIn(layout(el.dataset.place), el.dataset.id, Number(el.dataset.by)));
ACT['block-reset'] = el => setLayout(el.dataset.place, null);
ACT['block-add'] = el => { const id = el.value; el.value = ''; el.blur(); if (id) setLayout(el.dataset.place, [...layout(el.dataset.place), id]); };

// ---- nodes
const useBar = (name, v) => v === null ? null : h('div', {class: 'meter'}, h('span', {class: 'soft'}, name), h('div', {class: 'bar'}, h('i', {vars: {width: `${Math.min(100, v)}%`}})), h('span', null, percent(v)));
function nodeCard(d) {
  const u = useOf(d), gpu = d.telemetry?.gpus?.gpus?.[0]?.name ?? d.specs?.gpu_model, link = linkText(d);
  return h('a', {class: `card node${d.connected ? '' : ' away'}`, href: nodeLink(d.node_id), 'data-key': d.node_id},
    h('div', null, h('div', {class: 'between'}, h('h2', null, d.name || d.node_id), h('span', {class: 'soft'}, nodeState(d))), gpu ? h('p', {class: 'soft small'}, gpu) : null),
    d.connected ? h('div', {class: 'stack bars'}, useBar('CPU', u.cpu), useBar('GPU', u.gpu), useBar('Memory', u.memory)) : h('div', {class: 'stack bars'}, h('p', {class: 'soft'}, `Last heard ${ago(d.last_seen_ms, Date.now())}${u.cpu === null ? '' : ', with'}`), useBar('CPU', u.cpu), useBar('GPU', u.gpu), useBar('Memory', u.memory)),
    d.connected ? facts([['Working on', listed([...new Set(runningOn(d.node_id).map(r => r.job))]) || 'nothing'], ['Link', link], ['Disk free', diskText(d.telemetry)], ['Strength', strength(d.node_id)]]) : null);
}
function nodesPage() {
  return h('div', {class: 'page'}, devices().length ? h('div', {class: 'cards'}, devices().map(nodeCard)) : noNode('No node has joined yet. Press Add a node.'));
}
function nodePage(id) {
  const d = device(id);
  if (!d) return none(state.status ? 'This node is no longer listed.' : 'Reading…');
  const n = about(id), groups = state.groups?.groups?.groups ?? [], tier = (state.ratings?.nodes ?? []).find(r => r.node_id === id);
  const page = blocks('node', d);
  page.append(h('details', {'data-key': 'settings'}, h('summary', null, h('strong', null, 'Settings for this node')), h('div', {class: 'form'},
    h('label', {class: 'option'}, h('span', null, 'Whose is it?', h('small', null, 'A borrowed node gets work only when a job names it.')), h('select', {'data-on': 'trust', 'data-id': id}, options([...(n.trust ? [] : [['', 'not said yet']]), ['mine', 'mine'], ['borrowed', 'borrowed']], n.trust ? n.trust === 'borrowed' ? 'borrowed' : 'mine' : ''))),
    h('label', {class: 'option'}, h('span', null, 'Strength', h('small', null, 'eef rates it from its hardware, or you say.')), h('select', {'data-on': 'tier', 'data-id': id}, options([['', `eef decides${tier?.auto_tier ? `: ${{high: 'strong', mid: 'medium', low: 'light'}[tier.auto_tier]}` : ''}`], ['high', 'strong'], ['mid', 'medium'], ['low', 'light']], tier?.source === 'owner' ? tier.tier : ''))),
    groups.map(g => h('label', {class: 'tick', 'data-key': g.id}, h('input', {type: 'checkbox', 'data-on': 'member', 'data-id': g.id, 'data-node': id, checked: (g.members ?? []).includes(id)}), `In the group ${g.name}`)),
    h('p', {class: 'soft small'}, `Its own permissions, and Bypass everything, are set only at that node, in its eef node app. Its id is ${id}.`))));
  return page;
}
function nodeActions(id) {
  const d = device(id);
  if (!d) return [];
  const held = d.telemetry?.local_usage?.override?.mode === 'busy';
  return [btn('Arrange', 'edit'), btn('Rename', 'rename', {'data-id': id}), d.connected ? btn(held ? 'Mark as free' : 'Mark as busy', 'busy', {'data-id': id, 'data-held': held ? 'yes' : 'no'}) : null];
}
ACT.rename = el => dialog('Rename this node', h('form', {class: 'form', 'data-form': 'rename', 'data-id': el.dataset.id}, h('label', {class: 'field'}, 'Name', h('input', {name: 'name', maxlength: 64, placeholder: device(el.dataset.id)?.node_name, value: nameOf(el.dataset.id)}), h('small', {class: 'soft'}, 'Leave it empty for the name it came with.')), h('div', {class: 'row'}, h('button', {class: 'btn main'}, 'Rename'), btn('Cancel', 'close'))));
ACT.busy = async el => {
  const held = el.dataset.held === 'yes';
  told(await post('/api/commands/node/busy', {schema_version: 1, node_id: el.dataset.id, command: held ? {clear: {}} : {set: {mode: 'busy', reason: 'asked from the dashboard'}}}), held ? 'Marked as free. eef may use it again.' : 'Marked as busy. Its work moves to a free node.');
};
ACT.trust = async el => {
  if (!el.value) return;
  const owned = el.value === 'mine', {runtime_id} = await get('/api/commands/nodes');
  state.nodes = await post('/api/commands/nodes', {schema_version: 1, expected_runtime_id: runtime_id, command: {operation: 'trust', node: el.dataset.id, owned, borrowed: !owned}});
  toast(owned ? 'Marked as yours.' : 'Marked as borrowed.');
};
ACT.tier = async el => { await post('/api/commands/node-ratings', el.value ? {set: {node_id: el.dataset.id, tier: el.value}} : {clear: {node_id: el.dataset.id}}); toast('Saved.'); };
const changeGroups = async change => { const r = await post('/api/commands/node-groups', change); state.groups = {...state.groups, groups: r.groups}; };
ACT.member = async el => {
  const {id, node} = el.dataset, own = state.roles?.node_permissions?.[node]?.work, now = state.groups?.groups?.groups ?? [], next = now.map(g => g.id === id ? {...g, members: el.checked ? [...(g.members ?? []), node] : (g.members ?? []).filter(m => m !== node)} : g);
  if (!own && !worksAlone(node, now) && worksAlone(node, next) && !goAhead(nameOf(node))) { el.checked = !el.checked; return; }
  await changeGroups({[el.checked ? 'add' : 'remove']: {id: el.dataset.id, node: el.dataset.node}}); toast('Saved.'); };

// ---- network
// Rings show how the PC is, lines how its connection is.
const kind = d => !d.connected ? 'gone' : about(d.node_id).busy ? 'used' : 'free';
// A node says before it goes. One that is not back after five minutes is offline.
const goes = d => { const l = d.leaving, now = Date.now(); if (!l || now > l.at_ms + 300000) return null;
  return l.why === 'stop' || l.why === 'windows' ? (d.connected ? {stop: 'closing', windows: 'shutting down'}[l.why] : null) : d.connected && l.at_ms > now + 5000 ? 'restarts soon' : l.why === 'update' ? 'updating' : 'restarting'; };
const kindWord = d => goes(d)?.replace(/^./, c => c.toUpperCase()) ?? ({gone: 'Offline', used: usedWord(d).replace(/^./, c => c.toUpperCase()), free: null})[kind(d)];
const circleLabel = d => `${d.name}, ${(kindWord(d) ?? 'Free').toLowerCase()}`;
// A click on a name turns it into a field, right where it is.
const nameTag = d => state.naming === d.node_id
  ? h('form', {class: 'naming', 'data-form': 'name', 'data-id': d.node_id}, h('input', {name: 'name', maxlength: 64, 'aria-label': 'Name', autocomplete: 'off', placeholder: d.node_name, value: d.name}))
  : h('strong', null, h('button', {type: 'button', class: 'name', 'data-do': 'name', 'data-id': d.node_id, title: `${d.name}: click to rename`}, d.name));
const stopNaming = () => { const id = state.naming; state.naming = null; render(); if (id) document.querySelector(`[data-do=name][data-id="${CSS.escape(id)}"]`)?.focus(); };
ACT.name = el => { state.naming = el.dataset.id; render(); const field = document.querySelector('.naming input'); field?.focus(); field?.select(); };
const wire = d => !d.connected ? 'gone' : {good: 'good', degraded: 'ok', bad: 'poor'}[about(d.node_id).link?.grade] ?? 'unknown';
const pingText = ms => `${ms < 10 ? Math.round(ms * 10) / 10 : Math.round(ms)} ms`;
const KEYS = [['free', 'free'], ['used', 'in use or low on memory'], ['gone', 'offline']], WIRES = [['good', 'good'], ['ok', 'OK'], ['poor', 'poor'], ['gone', 'none']];
const mapKey = () => h('p', {class: 'key', 'data-key': 'key'}, h('span', null, 'Ring: the node'), KEYS.map(([k, t]) => h('span', null, h('i', {class: `ring ${k}`}), t)), h('span', null, 'Line: the connection'), WIRES.map(([k, t]) => h('span', null, h('i', {class: `wire ${k}`}), t)));
// One or two nodes: the page is the o-v-o, with a node in each eye.
function owl(hub, other) {
  const link = other && about(other.node_id).link, on = other?.connected, ping = on && Number.isFinite(link?.rtt_ms) ? link.rtt_ms : null;
  const inside = d => { const u = useOf(d); return d.connected ? [h('b', null, percent(u.cpu)), h('span', null, 'CPU'), h('small', null, [u.gpu === null ? null : `GPU ${percent(u.gpu)}`, u.memory === null ? null : `Memory ${percent(u.memory)}`].filter(Boolean).join('  '))] : h('span', null, 'Offline'); };
  const eye = (d, side) => d ? h('a', {'data-key': side, class: `eye ${side}`, href: nodeLink(d.node_id), 'aria-label': circleLabel(d)}, inside(d)) : side === 'right' ? h('button', {type: 'button', 'data-key': side, class: `eye ${side}`, 'data-do': 'invite'}, h('b', null, '+'), h('span', null, 'Add a node')) : null;
  const under = d => h('div', null, nameTag(d), h('span', null, isHub(d) ? ['Coordinator', about(d.node_id).busy ? usedWord(d) : null].filter(Boolean).join(', ') : kindWord(d)));
  const tone = other ? wire(other) : 'none', ring = d => d ? kind(d) : 'none';
  return h('div', {class: 'owl', 'data-key': 'owl'},
    h('div', {class: 'face'}, svg('svg', {viewBox: '8 82 240 81', 'aria-hidden': 'true'}, svg('path', {class: tone, d: LOGO_MIDDLE}), svg('path', {class: `ring ${ring(hub)}`, d: LOGO.eyes[0]}), svg('path', {class: `ring ${ring(other)}`, d: LOGO.eyes[1]})), eye(hub, 'left'), eye(other, 'right')),
    h('div', {class: 'names'}, hub ? under(hub) : h('div', null, h('strong', null, state.status?.coordinator?.pc ?? 'Coordinator'), h('span', null, 'Coordinator')),
      h('div', {class: 'ping'}, ping === null ? null : h('strong', null, pingText(ping)), other ? h('span', {class: tone === 'poor' ? 'warn' : null}, linkWord(link, on)) : null, ping !== null && link.loss_percent > 0 ? h('span', {class: 'warn'}, `${link.loss_percent}% lost`) : null),
      other ? under(other) : h('div', null, h('span', null, 'Room for another node'))));
}
function star() {
  const spots = mapSpots(devices(), isHub), hub = spots[0], others = spots.slice(1), height = mapHeight(others.length), lines = others.map(s => ({...beakLine(hub, s, height), device: s.device}));
  return h('div', {class: 'scroll', 'data-key': 'map'}, h('div', {class: 'map', vars: {'aspect-ratio': `${MAP_WIDTH} / ${height}`}},
    svg('svg', {viewBox: `0 0 ${MAP_WIDTH} ${height}`, 'aria-hidden': 'true'}, ...lines.map(l => svg('path', {class: wire(l.device), d: l.d}))),
    lines.map(l => { const ms = about(l.device.node_id).link?.rtt_ms; return l.device.connected && Number.isFinite(ms) ? h('span', {class: 'ms', 'data-key': `ms-${l.device.node_id}`, vars: {left: `${l.x}%`, top: `${l.y}%`}}, pingText(ms)) : null; }),
    spots.map(({device: d, x, y, hub: middle}) => h('div', {'data-key': d?.node_id ?? 'hub', class: ['spot', middle ? 'hub' : y < 49 ? 'up' : null, d ? kind(d) : 'gone'].filter(Boolean).join(' '), vars: {left: `${x}%`, top: `${y}%`}},
      h('a', {href: d ? nodeLink(d.node_id) : '#network', 'aria-label': d ? circleLabel(d) : 'Coordinator'}, h('b', null, d?.connected ? percent(useOf(d).cpu) : '–', h('small', null, 'CPU'), middle ? h('small', null, 'Coordinator') : null)),
      h('div', {class: 'label'}, d ? nameTag(d) : h('strong', null, state.status?.coordinator?.pc ?? 'Coordinator'), middle ? null : h('span', null, kindWord(d)))))));
}
function networkPage() {
  const all = devices(), hub = all.find(isHub), others = all.filter(d => d !== hub), placed = others.some(d => d.network?.advertised_address);
  return h('div', {class: 'page'}, !all.length ? noNode('No node has joined yet. Press Add a node.') : others.length < 2 ? owl(hub, others[0]) : star(), all.length ? mapKey() : null,
    others.some(d => pings(d.node_id).length) ? section('Ping', h('div', {class: 'cards'}, others.filter(d => pings(d.node_id).length).map(pingChart))) : null,
    others.length ? section('Links', table(['Node', 'Quality', 'Ping', 'Slowest 5%', 'Varies by', 'Lost', placed ? 'Address' : null].filter(Boolean), others.map(d => {
      const l = about(d.node_id).link, ms = v => d.connected && Number.isFinite(v) ? `${v} ms` : '–', q = linkWord(l, d.connected);
      return h('tr', {'data-key': d.node_id, class: d.connected ? null : 'away'}, rowLink(nodeLink(d.node_id), d.name), h('td', {class: q === 'Poor' ? 'warn' : null}, q), h('td', null, ms(l?.rtt_ms)), h('td', null, ms(l?.rtt_p95_ms)), h('td', null, ms(l?.jitter_ms)), h('td', null, l && d.connected ? `${l.loss_percent}%` : '–'), placed ? h('td', null, d.network?.advertised_address ?? 'not reported') : null);
    }))) : null,
    all.some(d => about(d.node_id).traffic) ? section('Data use', table(['Node', 'Now', 'Today', 'This month', 'Mostly'], all.filter(d => about(d.node_id).traffic).map(d => {
      const t = about(d.node_id).traffic, sum = p => p.sent + p.received, now = sum(t.per_second);
      return h('tr', {'data-key': d.node_id, class: d.connected ? null : 'away'}, rowLink(nodeLink(d.node_id), d.name), h('td', null, now ? speedText(now * 8 / 1e6) : 'idle'), h('td', null, dataText(sum(t.today))), h('td', null, dataText(sum(t.month))), h('td', null, usesOf(t.month)[0]?.[0] ?? '–'));
    })), h('p', {class: 'soft small'}, 'What eef itself sent and received. Other programs are not counted.')) : null,
    others.length ? section('Speed', table(['Node', 'Connected by', 'To it', 'From it', 'Measured', ''], others.map(d => {
      const a = about(d.node_id), s = a.traffic?.speed;
      return h('tr', {'data-key': d.node_id, class: d.connected ? null : 'away'}, rowLink(nodeLink(d.node_id), d.name), h('td', null, WAYS[a.way] ?? '–'), h('td', null, s ? speedText(s.to_node_mbit) : '–'), h('td', null, s ? speedText(s.from_node_mbit) : '–'),
        h('td', null, s ? `${ago(s.at_ms, Date.now())}${s.way !== a.way && a.way ? `, by ${WAYS[s.way] ?? s.way}` : ''}` : 'not yet'), h('td', null, d.connected ? btn(state.testing === d.node_id ? 'Testing…' : 'Test speed', 'speed', {'data-id': d.node_id, disabled: Boolean(state.testing), title: 'Sends up to 12 MB'}, 'slim') : null));
    }))) : null,
    h('div', {class: 'columns'}, section('Joining and leaving', feed(state.feed.filter(e => e[2] === 'link').slice(-6).reverse())), section('This coordinator', coordinatorFacts())));
}
const coordinatorFacts = () => { const c = state.status?.coordinator ?? {}, up = state.status?.world?.uptime; return facts([['Runs on', c.pc], ['State', words(c.state)], ['Version', state.status?.version], ['Nodes connected', c.connected_nodes], ['Running since', Number.isFinite(up) ? when(Date.now() - up * 1000) : null]]); };
ACT.speed = async el => {
  state.testing = el.dataset.id; render();
  try { const {speed: s} = await post('/api/diagnostics/speed', {node_id: el.dataset.id}); toast(`${speedText(s.to_node_mbit)} to it, ${speedText(s.from_node_mbit)} from it, ping ${pingText(s.ping_ms)}.`); state.nodes = await get('/api/commands/nodes'); }
  finally { state.testing = null; render(); }
};
// Opens the Settings page of the eef node on the PC where it is clicked.
ACT['copy-link'] = async () => { await navigator.clipboard.writeText(`${location.protocol}//127.0.0.1:51336/#settings?invite=${$('code').value.replace(/\s+/g, '').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')}`); toast('Copied. It works on a PC that has eef.'); };
ACT.copy = async el => { await navigator.clipboard.writeText($('code').value); toast('Copied.'); };

// ---- jobs
const FILTERS = {all: ['All', () => true], running: ['Running', g => ['running', 'approved'].includes(g.status)], waiting: ['Waiting for you', g => g.status === 'proposed'], bad: ['Did not finish', g => jobBad(g.status)], done: ['Finished', g => g.status === 'succeeded']};
const jobsPage = () => h('div', {class: 'page'}, h('div', {class: 'tabs', role: 'group', 'aria-label': 'Show'}, Object.entries(FILTERS).map(([k, [t, f]]) => h('button', {type: 'button', 'data-do': 'jobs', 'data-id': k, 'aria-pressed': String(k === state.jobFilter)}, `${t} (${jobs().filter(f).length})`))),
  table(JOB_HEADS, jobRows(jobs().filter(FILTERS[state.jobFilter][1]).slice(0, 200)), jobs().length ? 'Nothing here.' : 'Nothing yet. What eve and your apps do on your nodes shows here.'),
  refused().length ? section('Refused', feed(refused().reverse())) : null);
// ---- log: what happened, newest first, in words the coordinator makes
const KINDS = {all: 'All', nodes: 'Nodes', roles: 'Roles', jobs: 'Jobs', modules: 'Modules', settings: 'Settings', eef: 'eef'};
function logPage() {
  const log = state.log;
  if (!log) return none('Reading…');
  const lines = log.lines.filter(l => state.logKind === 'all' || l.kind === state.logKind), days = Map.groupBy(lines, l => new Date(l.at_ms).toLocaleDateString([], {weekday: 'long', day: 'numeric', month: 'long'}));
  return h('div', {class: 'page'}, h('div', {class: 'tabs', role: 'group', 'aria-label': 'Show'}, Object.entries(KINDS).map(([k, t]) => h('button', {type: 'button', 'data-do': 'log-kind', 'data-id': k, 'data-key': k, class: `k-${k}`, 'aria-pressed': String(k === state.logKind)}, t))),
    [...days].map(([day, list]) => section(day, h('ol', {class: 'feed kinds'}, list.map(l => h('li', {'data-key': l.seq}, h('time', null, clock(l.at_ms)), h('b', {class: `k-${l.kind}`}, KINDS[l.kind]), h('span', {class: l.tone}, l.text)))))), lines.length ? null : none(log.next === null ? 'Nothing yet.' : 'Nothing here in the part that is shown.'),
    log.next === null ? null : h('div', {class: 'row'}, btn('Show older', 'log-older')),
    h('p', {class: 'soft small'}, 'A node sees this page when one of its ', h('a', {href: '#roles'}, 'roles'), ' may read the log.'));
}
ACT['log-kind'] = el => { state.logKind = el.dataset.id; render(); };
ACT['log-older'] = () => readLog(state.log.next);
// The newest lines are read again and again; older ones, once shown, stay.
async function readLog(before = null) {
  const page = await get(`/api/commands/log?limit=100${before === null ? '' : `&before=${before}`}`), old = state.log?.lines ?? [], last = page.lines.at(-1)?.seq ?? 0;
  if (before !== null) state.log = {lines: [...old, ...page.lines], next: page.next_before};
  // With a gap between, the older part would look complete when it is not.
  else if (old.some(l => l.seq >= last) && page.lines.length) state.log = {lines: [...page.lines, ...old.filter(l => l.seq < last)], next: state.log.next};
  else state.log = {lines: page.lines, next: page.next_before};
}
ACT.jobs = el => { state.jobFilter = el.dataset.id; render(); };
function jobPage(id) {
  const g = state.graphs.find(x => x.graph_id === id);
  if (!g) return none(state.status ? 'This job is no longer listed.' : 'Reading…');
  const moves = (g.parts ?? []).flatMap(p => (p.timeline?.moves ?? []).map(m => [m.at_ms, `${p.part_id} moved from ${nameOf(m.from_node)} to ${nameOf(m.to_node)}: ${words(m.reason)}`]));
  return h('div', {class: 'page'}, h('div', {class: 'figures big panel'}, figure(jobState(g.status), 'State'), figure(`${(g.parts ?? []).filter(p => p.status === 'succeeded').length} of ${(g.parts ?? []).length}`, 'Parts done'), figure(tookText(g, Date.now()), 'Took')),
    g.status === 'proposed' ? section('Waiting for your OK', h('p', null, askedBy(g)), wouldDo(g), yesOrNo(g)) : g.asked ? h('p', {class: 'soft'}, askedBy(g), g.asked.by_list ? ' Your lists allow it, so nobody was asked.' : '') : null,
    section('Parts', table(['Part', 'Does', 'Node', 'State', 'After', ''], (g.parts ?? []).map(p => h('tr', {'data-key': p.part_id}, h('th', {scope: 'row'}, p.part_id), h('td', null, CAN[p.capability] ?? p.capability), h('td', null, h('a', {href: nodeLink(placedOn(p))}, nameOf(placedOn(p)))),
      h('td', {class: `wrap${jobBad(p.status) ? ' warn' : ''}`}, jobState(p.status), p.refusal || p.pause_reason ? h('small', null, ` ${words(p.refusal || p.pause_reason)}`) : null), h('td', null, listed(p.depends_on ?? []) || '–'), h('td', null, p.attempts ? btn('Show result', 'output', {'data-id': id, 'data-part': p.part_id}, 'slim') : null))), 'It has no parts.')),
    state.output?.graph === id ? section(`Result of ${state.output.part}`, h('pre', {class: 'answer'}, state.output.text)) : null, moves.length ? section('Moved', feed(moves)) : null,
    section('Times', facts([['Created', when(g.created_ms)], ['Approved', g.approved_ms ? when(g.approved_ms) : 'not yet'], ['Last change', when(g.updated_ms)]])));
}
async function graph(command) {
  const {runtime_id} = await get('/api/commands/graphs');
  return post('/api/commands/graphs', {schema_version: 1, expected_runtime_id: runtime_id, command});
}
ACT.stop = async el => { await graph({operation: 'stop', graph: el.dataset.id}); toast('Asked it to stop.'); };
const FAILED = {python_stdout_byte_limit: 'The result was larger than this job allowed, so it was dropped.', input_control_asked_nothing_done: 'Nothing was done yet: the person at that node was asked to allow mouse and keyboard control. Run it again once they accept.', input_control_off_nothing_done: 'Nothing was done: that node does not allow mouse and keyboard control from other nodes.', private_folder_nothing_done: 'Nothing was done: the person at that node keeps this folder private.'};
ACT.output = async el => { const {output} = await graph({operation: 'output', graph: el.dataset.id, part: el.dataset.part}); state.output = {graph: el.dataset.id, part: el.dataset.part, text: answerText(output) || (output?.data ? JSON.stringify(output.data, null, 2) : output?.error_code ? (FAILED[output.error_code] ?? `It failed: ${output.error_code}`) : output?.success == null ? 'No result yet.' : 'It finished without a result to show.')}; };
async function runGraph(name, parts) { await graph({operation: 'propose', graph: name, spec: {parts}}); await graph({operation: 'approve', graph: name}); }
const part = (part_id, node_id, capability, action, params, more = {}) => ({part_id, node_id, capability, action, params, resource_id: null, model_id: null, backend: null, model_role: null, max_execution_ms: 10000, max_result_bytes: 4096, depends_on: [], repeat_safe: false, max_attempts: 1, continuous: null, yield_to_user: true, alternates: [], ...more});
const askable = () => (state.status?.models ?? []).filter(m => device(m.node_id)?.connected && (m.model_metadata?.capabilities ?? []).includes('llm.infer'));
ACT['new-job'] = () => {
  const list = askable();
  dialog('Ask a model', list.length ? h('form', {class: 'form', 'data-form': 'ask'}, h('label', {class: 'field'}, 'Model', h('select', {name: 'model'}, list.map((m, i) => h('option', {value: i}, `${m.model_id} on ${nameOf(m.node_id)}${m.status === 'loaded' ? ' (loaded)' : ''}`)))),
    h('label', {class: 'field'}, 'What do you want to ask?', h('textarea', {name: 'prompt', rows: 4, required: true, maxlength: 20000})), h('div', {class: 'row'}, h('button', {class: 'btn main'}, 'Ask'), btn('Close', 'close')), h('p', {class: 'soft small'}, 'It also shows on the Activity page. A model that is not loaded takes longer the first time.')) : none('No connected node offers a text model yet. Add one on the node itself, on its Models page.'), list.length ? null : btn('Close', 'close'));
};
async function askModel(form) {
  const m = askable()[Number(form.elements.model.value)], prompt = form.elements.prompt.value.trim(), name = `model-run-${Date.now()}`, seconds = 300, out = h('pre', {class: 'answer', 'aria-live': 'polite'}, 'Starting…');
  if (!m) throw new Error('That model is not available any more.');
  form.parentNode.querySelector('.answer')?.remove();
  form.after(out);
  try { await runGraph(name, [part('infer', m.node_id, 'llm.infer', 'run', {model_id: m.model_id, model: m.model_id, backend: m.backend, messages: [{role: 'user', content: prompt}], max_tokens: 1024, timeout: seconds, live_output: true}, {model_id: m.model_id, backend: m.backend, max_execution_ms: seconds * 1000, max_result_bytes: 65536, yield_to_user: false})]); } catch (e) { out.remove(); throw e; }
  const began = Date.now(), end = began + seconds * 1000 + 15000;
  while (Date.now() < end) {
    await new Promise(r => setTimeout(r, 500));
    const status = (await graph({operation: 'show', graph: name})).graphs[0].status, live = ['approved', 'proposed'].includes(status) ? null : (await graph({operation: 'output', graph: name, part: 'infer'}).catch(e => { if (status !== 'running') throw e; return null; }))?.output;
    const text = answerText(live);
    if (status === 'running' || ['approved', 'proposed'].includes(status)) { const waited = Math.round((Date.now() - began) / 1000); out.textContent = text || (waited < 10 ? 'Thinking…' : `Still working, ${waited} s. A model that has to load first can take a minute or two.`); continue; }
    out.textContent = text || (status === 'succeeded' ? 'It answered with nothing.' : `${jobState(status)}. ${live?.data?.error ?? live?.error ?? ''}`);
    return;
  }
  out.textContent = `Still running. Look at ${name} on the Activity page.`;
}

// ---- models and modules: a grid by node; nothing changes until Apply
function grid(kind, head, rows, cell) {
  const q = state[kind];
  return h('div', {class: 'scroll'}, h('table', null, h('thead', null, h('tr', null, h('th', {scope: 'col'}, head), devices().map(d => h('th', {scope: 'col'}, d.name || d.node_id)))), h('tbody', null, rows.map(r => h('tr', {'data-key': r.id}, h('th', {scope: 'row'}, r.name ?? r.id, r.about ? h('small', null, r.about) : null), devices().map(d => {
    const key = `${d.node_id}|${r.id}`, c = cell(r, d), doing = state.working.get(key);
    return h('td', null, doing ? h('span', {class: 'soft'}, doing) : c.to === undefined || !d.connected ? h('span', {class: 'soft'}, d.connected ? c.state ?? c.text : 'offline') : h('div', {class: 'row'}, h('button', {type: 'button', class: `cell${q.has(key) ? ' changed' : c.on ? ' on' : ''}`, 'data-do': 'cell', 'data-kind': kind, 'data-node': d.node_id, 'data-id': r.id, 'data-to': c.to, 'aria-pressed': String(q.has(key))}, q.has(key) ? c.will : c.text), c.state ? h('span', {class: 'soft'}, c.state) : null));
  }))))));
}
ACT.cell = el => { const {kind, node, id, to} = el.dataset, key = `${node}|${id}`; if (!state[kind].delete(key)) state[kind].set(key, {node, id, on: to === 'on'}); render(); };
ACT.clear = el => { state[el.dataset.kind].clear(); render(); };
const plan = (kind, body) => state[kind].size ? h('div', {class: 'plan', 'data-key': 'plan'}, h('div', null, body), btn('Clear', 'clear', {'data-kind': kind}), btn('Apply', `apply-${kind}`, {}, 'main')) : null;
function modelsPage() {
  const all = state.status?.models ?? [], ids = [...new Set(all.map(m => m.model_id))].sort();
  return h('div', {class: 'page'}, ids.length ? grid('models', 'Model', ids.map(id => { const m = all.find(x => x.model_id === id); return {id, about: [m.size_bytes ? gib(m.size_bytes) : null, m.backend === 'llamacpp' ? 'llama.cpp' : words(m.backend), m.tools === true ? 'made for tools' : m.tools === false ? 'not made for tools' : null].filter(Boolean).join(', ')}; }), (r, d) => {
    const m = all.find(x => x.node_id === d.node_id && x.model_id === r.id);
    if (!m) return {text: 'not here'};
    const on = m.status === 'loaded';
    return {on, state: on ? 'loaded' : 'not loaded', text: on ? 'Unload' : 'Load', will: on ? 'will unload' : 'will load', to: ['ollama', 'llamacpp'].includes(m.backend) ? on ? 'off' : 'on' : undefined};
  }) : none('No node offers a model yet. Add one on the node itself, on its Models page.'), plan('models', `${plural(state.models.size, 'change')} ready.`), h('p', {class: 'soft'}, 'A model that is not loaded loads by itself when it is first used.'));
}
async function changeModel({node, id, on}) {
  const key = `${node}|${id}`, m = (state.status?.models ?? []).find(x => x.node_id === node && x.model_id === id), llama = m?.backend === 'llamacpp', mark = t => { state.working.set(key, t); render(); };
  const ask = async (runtime, command) => { const r = await post('/api/commands/node/model-lifecycle', {schema_version: 1, expected_node_id: node, expected_runtime_id: runtime, command}); return asked(r) ? null : r.result ?? r.data ?? r; };
  mark('asking…');
  try {
    const now = await ask(null, {operation: 'show', operation_id: null}), slot = (now?.models ?? []).find(x => x.model_id === id), operation_id = crypto.randomUUID();
    if (!now?.runtime_id || llama && !slot) throw new Error(`${nameOf(node)} cannot change ${id} from here.`);
    if (!await ask(now.runtime_id, llama ? {operation: on ? 'load' : 'unload', model: id, generation: slot.generation, operation_id} : {operation: on ? 'prepare_ollama' : 'release_ollama', model: id, operation_id})) { toast(`Asked the person at ${nameOf(node)} first.`); return; }
    for (let i = 0; i < 240; i += 1) {
      await new Promise(r => setTimeout(r, 1000));
      const phase = (await ask(null, {operation: 'show', operation_id}))?.receipt?.phase ?? 'running';
      if (phase === 'completed') { toast(`${id} is ${on ? 'loaded on' : 'unloaded from'} ${nameOf(node)}.`); return; }
      if (['failed', 'cancelled', 'interrupted'].includes(phase)) throw new Error(`${id} on ${nameOf(node)}: ${phase}.`);
      mark(`${words(phase)}…`);
    }
    toast(`${id} is still being changed on ${nameOf(node)}.`);
  } finally { state.working.delete(key); }
}
ACT['apply-models'] = async () => { const list = [...state.models.values()]; state.models.clear(); for (const r of await Promise.allSettled(list.map(changeModel))) if (r.status === 'rejected') toast(r.reason.message, true); };
function moduleList() {
  const known = state.catalogue ?? [], extra = new Set(devices().flatMap(d => d.telemetry?.modules ?? []));
  for (const m of known) extra.delete(m.id);
  // What people added, such as eve, before the parts of eef.
  return [...[...extra].sort().map(id => ({id, description: 'Added on a node. That node’s own page says more', requires: [], capabilities: [], permissions: []})), ...known];
}
const modulesOnNode = (node, id) => { const d = device(node), m = moduleList().find(x => x.id === id); return Boolean(d && m && moduleOn(d, m)); };
const modulesPlan = () => modulePlan([...state.modules.values()], moduleList(), modulesOnNode);
function modulesPage() {
  const steps = state.modules.size ? modulesPlan() : [], asks = [...new Set(steps.filter(s => s.on).flatMap(s => moduleList().find(m => m.id === s.id)?.permissions ?? []))], added = [...views().pages, ...views().blocks], from = [...new Set(added.map(v => v.module))];
  return h('div', {class: 'page'}, state.note ? h('div', {class: 'panel', 'data-key': 'note'}, state.note.map(t => h('p', null, t))) : null,
    state.catalogue ? grid('modules', 'Module', moduleList().map(m => ({id: m.id, name: moduleName(m.id), about: h('span', {title: m.id}, m.description)})), (r, d) => { const on = modulesOnNode(d.node_id, r.id); return {on, text: on ? 'on' : 'off', will: on ? 'will turn off' : 'will turn on', to: on ? 'off' : 'on'}; }) : none('Reading…'),
    plan('modules', [h('ul', null, steps.map(s => h('li', null, `${nameOf(s.node)}: turn ${s.on ? 'on' : 'off'} ${moduleName(s.id)}${s.why ? `, because of ${moduleName(s.why)}` : ''}`))), asks.length ? h('p', null, `It asks for: ${asks.join(', ')}`) : null, h('p', {class: 'soft'}, 'It changes within seconds.')]),
    from.length ? section('Pages and blocks from modules', h('p', {class: 'soft'}, 'They run in a frame of their own and see only what you allow.'), table(['Module', 'Adds', 'Wants to read', 'To allow it'], from.map(id => { const list = added.filter(v => v.module === id), v = list[0]; return h('tr', {'data-key': id}, h('th', {scope: 'row'}, id, h('small', null, v.about)), h('td', {class: 'wrap'}, listed(list.map(x => x.title))), h('td', {class: 'wrap'}, v.routes.map(r => r.path).join(', ') || 'nothing'), h('td', {class: 'wrap'}, v.routes.length ? h('code', null, `eef standing-grants add --principal ${v.principal} --class module_api`) : '–')); }), '')) : null,
    dashboards());
}
ACT['apply-modules'] = async () => {
  const steps = modulesPlan(), note = [];
  for (const node of new Set(steps.map(s => s.node))) {
    const ids = on => steps.filter(s => s.node === node && s.on === on).map(s => s.id);
    try {
      const r = await post('/api/commands/node/modules', {schema_version: 1, node_id: node, enable: ids(true), disable: ids(false), apply: true});
      note.push(asked(r) ? `${nameOf(node)}: asked the person there first.` : `${nameOf(node)}: done. It changes within seconds.`);
      for (const [k, q] of state.modules) if (q.node === node) state.modules.delete(k);
    } catch (e) { note.push(`${nameOf(node)}: ${e.message}`); }
  }
  state.note = note;
};
// eef's own dashboards by a plain name; others by their id.
const DASHBOARDS = {'eef.workbench': 'eef', 'eef.dashboard': 'eef, the earlier dashboard'};
const dashboards = () => section('Dashboards', h('p', {class: 'soft'}, 'A dashboard is a module too, so you can swap this one for another at any time.'), h('ul', {class: 'list'}, (state.ui?.dashboards ?? []).map(d => h('li', {'data-key': d.id}, h('div', null, h('strong', null, DASHBOARDS[d.id] ?? d.id), h('small', null, ` ${d.version ?? ''} ${d.description ?? ''}`)), d.id === state.ui.active ? h('span', {class: 'fixed'}, 'in use') : btn('Use this one', 'dashboard', {'data-id': d.id}, 'slim')))));
ACT.dashboard = async el => { if (!confirm(`Switch to ${DASHBOARDS[el.dataset.id] ?? el.dataset.id}? You can switch back there or with: eef ui use eef.workbench`)) return; await post('/api/commands/ui', {schema_version: 1, active: el.dataset.id}); location.replace('/'); };

// ---- notices
const canShow = () => online().filter(d => (d.capabilities ?? []).includes('notify.show'));
function noticesPage() {
  const groups = state.groups?.groups?.groups ?? [], sent = state.graphs.filter(isNotice).sort((a, b) => b.created_ms - a.created_ms).slice(0, 40);
  return h('div', {class: 'page columns'}, section('Send one', h('form', {class: 'form', 'data-form': 'notice', 'data-key': 'notice'}, h('label', {class: 'field'}, 'To', h('select', {name: 'to'}, options([['', `Everyone (${plural(canShow().length, 'node')})`], ...groups.map(g => [`group:${g.id}`, g.name]), ...canShow().map(d => [d.node_id, d.name])], ''))),
      h('label', {class: 'field'}, 'What should it say?', h('input', {name: 'title', maxlength: 120, required: true})), h('label', {class: 'field'}, 'More text, if you like', h('textarea', {name: 'body', rows: 3, maxlength: 1000})), h('div', {class: 'row'}, h('button', {class: 'btn main', disabled: !canShow().length}, 'Show it')),
      h('p', {class: 'soft small'}, 'It shows on screen over whatever they are doing. Sound and position are under Settings.'))),
    section('Sent', table(['Notice', 'Sent'], sent.map(g => h('tr', {'data-key': g.graph_id}, h('th', {scope: 'row'}, g.parts?.[0]?.title ?? 'Notice', h('small', null, `To ${listed((g.parts ?? []).map(p => nameOf(p.node_id)))}`)), h('td', null, when(g.created_ms), h('small', {class: jobBad(g.status) ? 'warn' : null}, g.status === 'succeeded' ? 'Shown' : jobState(g.status))))), 'Nothing sent yet.')));
}
async function sendNotice(form) {
  const to = form.elements.to.value, title = form.elements.title.value.trim(), body = form.elements.body.value.trim(), members = (state.groups?.groups?.groups ?? []).find(g => `group:${g.id}` === to)?.members ?? [];
  const nodes = canShow().map(d => d.node_id).filter(id => !to || id === to || members.includes(id)).slice(0, 64);
  if (!title) throw new Error('Write what it should say first.');
  if (!nodes.length) throw new Error('Nobody there is online.');
  await runGraph(`notice-${Date.now()}`, nodes.map((id, i) => part(nodes.length === 1 ? 'notice' : `notice-${i + 1}`, id, 'notify.show', 'show', {title, ...(body ? {body} : {})})));
  form.reset();
  for (const f of form.elements) forget(f);
  toast('Sent.');
}

// ---- chat (the full set of chat tools is in the default dashboard)
const say = (operation, fields = {}) => post('/api/commands/chat', {operation, ...fields});
async function readChat() {
  state.chat = await say('state').catch(e => ({error: e.message}));
  if (state.route.page !== 'chat' || !state.chat.enabled) return;
  const talk = chatList(state.chat).find(c => c.id === state.talk), held = state.messages[state.talk];
  if (!talk?.revision || held?.revision === talk.revision) return;
  const {messages} = await say('messages', {conversation: talk.id, limit: 100});
  state.messages[talk.id] = {revision: talk.revision, messages};
  if (talk.unread && messages.length && document.visibilityState === 'visible') await say('read', {conversation: talk.id, message: messages.at(-1).id}).catch(() => {});
}
function chatPage() {
  const c = state.chat;
  if (!c) return none('Reading…');
  if (c.error) return none(`Chat is not available: ${c.error}`);
  if (!c.enabled) return h('div', {class: 'stack'}, h('p', null, 'Chat is off on this node.'), h('p', {class: 'soft'}, 'It is an optional module, and works between nodes that both have it on. Turn on eef.chat on the Modules page.'), h('div', null, h('a', {class: 'btn main', href: '#modules'}, 'Open Modules')));
  const list = chatList(c), talk = list.find(x => x.id === state.talk) ?? list[0], messages = state.messages[talk.id]?.messages ?? [], person = (c.people ?? []).find(p => `pc:${p.node_id}` === talk.id);
  const shut = person && person.chat !== 'ready' ? {off: 'Chat is off there.', needs_update: 'That node needs an update to chat.', pair_again: 'Pair that node again to chat.', key_changed: 'That node has a new key. Check it in eef.dashboard before you write.'}[person.chat] ?? 'That node cannot chat now.' : null;
  const from = m => m.from_node === c.node_id ? 'You' : (c.people ?? []).find(p => p.node_id === m.from_node)?.name ?? m.from_name ?? 'someone';
  return h('div', {class: 'chat'}, h('nav', {class: 'talks', 'aria-label': 'Conversations'}, list.map(x => h('button', {type: 'button', 'data-do': 'talk', 'data-id': x.id, 'data-key': x.id, 'aria-pressed': String(x.id === talk.id)}, h('span', {class: 'between'}, h('strong', null, x.name), x.unread ? h('span', {class: 'warn'}, String(x.unread)) : null), h('small', null, x.last?.deleted ? 'message deleted' : x.last?.text || x.last?.file?.name || (x.kind === 'room' ? 'Room' : 'No messages yet'))))),
    h('section', {class: 'talk', 'data-key': `talk-${talk.id}`}, h('ol', {class: 'log', 'data-key': 'log'}, messages.length ? messages.map(m => m.kind === 'room' ? h('li', {class: 'event', 'data-key': m.id}, m.text) : h('li', {class: m.from_node === c.node_id ? 'mine' : null, 'data-key': m.id}, h('small', null, `${from(m)}, ${clock(m.at_ms)}`), m.deleted ? h('span', {class: 'soft'}, 'message deleted') : m.text, m.file ? h('small', null, `File: ${m.file.name} (save it in eef.dashboard)`) : null)) : h('li', {class: 'event'}, 'No messages yet.')),
      shut ? h('p', {class: 'warn'}, shut) : h('form', {class: 'say', 'data-form': 'say', 'data-id': talk.id}, h('textarea', {name: 'text', rows: 1, maxlength: 4096, required: true, 'aria-label': `Message ${talk.name}`, placeholder: `Message ${talk.name}`}), h('button', {class: 'btn main'}, 'Send'))));
}
ACT.talk = async el => { state.talk = el.dataset.id; render(); await readChat(); };

// ---- settings
const YES = [['true', 'yes'], ['false', 'no']];
const SETTINGS = [['Notices', 'notices', [['enabled', 'Show notices', YES], ['sound_volume', 'Sound volume', '0 to 200 percent', [0, 200]], ['anchor', 'Where they show', [['bottom-centre', 'bottom'], ['centre', 'middle'], ['top-centre', 'top'], ['free-space', 'where there is room']]]]],
  ['When a node counts as in use', 'busy', [['enabled', 'Notice it by itself', YES], ['cpu', 'Other programs use this much CPU', 'percent, 0 is off', [0, 100]], ['gpu', 'Other programs use this much GPU', 'percent, 0 is off', [0, 100]], ['ram', 'Memory is this full', 'percent, 0 is off', [0, 100]], ['sustain_seconds', 'For at least this long', 'seconds', [1, 3600]], ['fullscreen', 'Full screen counts as in use', YES]]]];
const kindOfWork = k => ({status_read: 'reading how a node is doing', text_inference: 'asking a model', capture: 'camera, microphone and screen', files: 'files', process_control: 'running programs', network: 'web requests', node_rating: 'rating nodes', module_api: 'what a module’s pages read'})[k] ?? words(k);
const POLICIES = [['prompt', 'tell me'], ['auto', 'install by itself'], ['off', 'do not look']];
const presetOf = t => { const g = state.groups?.groups; return t === 'network' ? g?.network : t.startsWith('node:') ? g?.nodes?.[t.slice(5)] : g?.groups?.find(x => x.id === t)?.preset; };
// Sections on the left, settings on the right. READS are what a section asks
// the coordinator for when it opens; #settings/<section> leads straight to it.
const line = (title, note, control) => h('div', {class: 'option', 'data-key': `o-${title}`}, h('span', null, title, note ? h('small', null, note) : null), Array.isArray(control) ? h('div', {class: 'both'}, control) : control);
const pick = (act_, now, list, props = {}) => h('select', {'data-on': act_, 'data-key': `${act_}-${props['data-id'] ?? ''}`, ...props}, options(list, now));
const YESNO = [['true', 'yes'], ['false', 'no']];
const number = (act_, id, now, min, max, label) => h('input', {type: 'number', 'data-on': act_, 'data-id': id, 'data-key': `${act_}-${id}`, 'aria-label': label, min, max, value: now});
const READS = {general: {key: '/api/coordinator/takeover-key', backups: '/api/coordinator/backups', follow: '/api/coordinator/follow-main', startup: '/api/startup', update: '/api/update/status', config: '/api/config'}, work: {scheduling: '/api/commands/scheduling', config: '/api/config'}, joining: {credentials: '/api/commands/credentials'}, approvals: {standing: '/api/commands/standing-grants', principals: '/api/commands/principals'}};
const SECTIONS = {
  general: ['This coordinator', s => [
    section('Starting', s.startup?.supported ? line('Start with Windows', 'When you sign in to this PC.', pick('startup', String(s.startup.enabled), YESNO)) : null, line('Restart it', 'Nodes connect again by themselves within a minute.', btn('Restart', 'restart'))),
    s.follow && (s.follow.on || elsewhere()) ? section('Backup', s.key?.handover?.offered ? line(`${s.key.handover.offered.main} wants to hand this network over`, 'This PC becomes the main coordinator and the other one its backup.', btn('Take it', 'take', {}, 'main slim')) : null, line('Keep the setup of the main coordinator', s.follow.problem ? `The last copy did not work: ${s.follow.problem}` : s.follow.on ? `Copied from ${s.follow.main}${s.follow.copied_ms ? ` ${ago(s.follow.copied_ms, Date.now())}` : ''}. What you change here is replaced.` : 'Its names, groups, roles, module commands and removed nodes, every minute. This one’s own are replaced.', pick('follow', String(s.follow.on), YESNO)), s.config && !s.follow.standing ? line('Priority among backups', 'If you have several, nodes use the one with the highest number first. Give each its own.', number('config', 'coordinator.priority', s.config.coordinator?.priority ?? 100, 0, 1000, 'Priority among backups')) : null, s.follow.standing ? line('Chosen on the main coordinator', s.follow.standing.on ? 'This one may stand in. The order of the backups is set there too.' : 'This one may not stand in. Taking over here by hand still works.') : null, s.follow.on ? line('Pass nodes on to the main', 'For nodes that cannot reach the main but can reach this PC. It cannot read what they send.', pick('passon', String(!!s.follow.pass_on), YESNO)) : null, s.key?.mains_copy ? line('Become the main', `With the takeover key of ${s.key.mains_copy.coordinator_id}, when that one is lost or moves here.`, btn('Use the key', 'become', {}, 'slim')) : null) : null,
    s.backups && !s.follow?.on && !elsewhere() ? section('Backups', s.backups.backups.length ? s.backups.backups.map((b, i) => line(nameOf(b.node_id), `${i ? `Number ${i + 1} in line` : 'Goes first when this coordinator is away'}. ${s.key?.handover?.offer?.node_id === b.node_id ? 'Say yes there now: Settings, This coordinator, Take it.' : b.asked_ms ? `In touch ${ago(b.asked_ms, Date.now())}.` : 'Not heard from since this coordinator started.'}`,
      [s.key?.handover?.offer?.node_id === b.node_id ? btn('Stop the transfer', 'handover', {}, 'slim') : btn('Transfer', 'handover', {'data-id': b.node_id, title: 'Make that PC the main coordinator.'}, 'slim'), i ? btn('Move up', 'backup-up', {'data-id': b.node_id, 'data-place': i}, 'slim') : null, pick('backup', b.on ? 'on' : 'off', [['on', 'may stand in'], ['off', 'may not']], {'data-id': b.node_id, 'aria-label': `Whether ${nameOf(b.node_id)} may stand in`}), pick('backup-see', b.see ? 'on' : 'off', [['off', 'sees its own'], ['on', 'sees what this one sees']], {'data-id': b.node_id, title: 'It can look at this network and change nothing.', 'aria-label': `What ${nameOf(b.node_id)} sees`})])) : line('No backup yet', 'A second coordinator can stand in while this one is off. On that PC, open Settings, This coordinator, and turn on Keep the setup of the main coordinator. Then you choose here.')) : null,
    s.key && !s.follow?.on ? section('Takeover key', s.key.moved_away ? line('This coordinator moved to another PC', 'Your nodes use that one now.') : null,
      line(s.key.on ? `You have a key, made ${ago(s.key.key_made_ms, Date.now())}` : 'If this PC is lost', s.key.on ? 'With it and the locked copy another PC can become this coordinator. Backups get the copy by themselves.' : 'With a key that only you have, another PC can become this coordinator, and your nodes stay.',
        [btn(s.key.on ? 'Make a new key' : 'Make a key', 'takeover-key', {}, 'slim'), s.key.copy ? h('a', {class: 'btn slim', href: '/api/coordinator/takeover-copy', download: 'eef-takeover-copy.json'}, 'Save the copy') : null]),
      s.key.on ? null : line('Move a coordinator here', 'From another PC, with its key and its saved copy.', btn('Use a key', 'become', {}, 'slim'))) : null,
    section('Updates', s.update ? line(s.update.restart_required ? 'Restart to finish the update' : s.update.update_available ? `eef ${s.update.latest_version} is ready` : 'eef is up to date', `You have ${s.update.current_version}.${s.update.last_checked_ms ? ` Last looked ${ago(s.update.last_checked_ms, Date.now())}.` : ''}${s.update.last_error ? ` It could not look: ${s.update.last_error}` : ''}`, s.update.restart_required ? btn('Restart', 'restart') : s.update.update_available ? btn('Install it', 'update-apply', {}, 'main') : btn('Look now', 'update-check')) : null,
      s.config ? line('New versions', null, pick('config', s.config.update?.policy, POLICIES, {'data-id': 'update.policy'})) : null),
    section('About', coordinatorFacts())]],
  looks: ['Appearance', () => [section('Colours', line('Colours', 'Kept in this browser.', pick('theme', stored('eef.workbench.theme', 'dark'), [['dark', 'dark'], ['light', 'light'], ['system', 'like Windows']])), h('p', {class: 'soft small'}, 'Press Arrange on Home or on a node to choose what those pages show.')), dashboards(), h('p', {class: 'soft small'}, 'If a dashboard ever breaks, the ', h('a', {href: '/app/recovery'}, 'built-in page'), ' always works.')]],
  nodes: ['Nodes', () => nodeSettings()],
  work: ['Work', s => [section('How much runs at once', s.scheduling ? [line('Jobs on one node', '0 is no limit from here. Each node keeps its own limits.', number('limit', 'max_in_flight', s.scheduling.saved_policy.max_in_flight, 0, 4096, 'Jobs on one node')), line('Of one kind on one node', '0 is no limit from here.', number('limit', 'per_provider_concurrency', s.scheduling.saved_policy.per_provider_concurrency, 0, 4096, 'Of one kind on one node'))] : null),
    section('What is kept', s.config ? line('Jobs to remember', 'Older finished jobs are removed.', number('config', 'jobs.max_count', s.config.jobs?.max_count, 1, 10000, 'Jobs to remember')) : null)]],
  joining: ['Joining', s => { const policy = s.credentials?.saved_policy; return [
    h('p', {class: 'soft'}, 'Who can join is on the ', h('a', {href: '#invites'}, 'Invites page'), '.'),
    section('Nodes that may sign in', policy?.identities?.length ? h('ul', {class: 'list'}, policy.identities.map(x => h('li', {'data-key': x.node_id}, h('span', null, nameOf(x.node_id), x.state === 'provisioned' ? null : h('small', null, ` ${words(x.state)}`)), x.state === 'provisioned' && !(device(x.node_id) && isHub(device(x.node_id))) ? btn('Remove', 'sign-in-remove', {'data-id': x.node_id}, 'slim') : null))) : none('None yet.')),
    policy ? section('The old shared key', line('Let nodes in with it', 'Older nodes used one key for all. Say no when every node above has its own sign-in.', pick('legacy', String(policy.allow_legacy), YESNO))) : null]; }],
  approvals: ['Approvals', s => { const g = s.standing, people = (s.principals?.principals ?? []).filter(p => p.state !== 'revoked'), given = (g?.standing_grants ?? []).filter(x => x.active); return [
    section('Without asking you', g ? line('Approve the safe kinds', `Only for signed automations, on nodes that are yours: ${listed(g.auto_grant.safe.map(kindOfWork))}.`, pick('auto-grant', String(g.auto_grant.enabled), YESNO)) : null, state.roles ? h('p', {class: 'soft small'}, 'What each node may do is on the ', h('a', {href: '#roles'}, 'Roles page'), '.') : null),
    section('Approved ahead of time', given.length ? h('ul', {class: 'list'}, given.map(x => h('li', {'data-key': x.grant_id}, h('span', null, `${people.find(p => p.principal_id === x.principal_id)?.name ?? 'An automation'}: ${kindOfWork(x.class)}`, h('small', null, ` ${x.node_id ? `on ${nameOf(x.node_id)}, ` : ''}until ${when(x.expires_ms)}`)), btn('Take it back', 'grant-revoke', {'data-id': x.grant_id}, 'slim')))) : none('Nothing.')),
    section('Automations with their own identity', people.length ? h('ul', {class: 'list'}, people.map(p => h('li', {'data-key': p.principal_id}, h('span', null, p.name, h('small', null, ` on ${nameOf(p.node_id)}${p.state === 'pending' ? ', not signed in yet' : ''}`)), btn('Remove', 'principal-revoke', {'data-id': p.principal_id}, 'slim')))) : none('None yet. eve and other automations will show here.'))]; }],
};
function settingsPage([at = 'general'] = []) {
  const here = SECTIONS[at] ? at : 'general';
  return h('div', {class: 'page roles'}, h('nav', {class: 'talks', 'aria-label': 'Settings'}, Object.entries(SECTIONS).map(([id, [title]]) => h('a', {href: routeTo('settings', id), 'data-key': id, 'aria-current': id === here ? 'page' : null}, title))),
    h('div', {class: 'stack settings', 'data-key': `set-${here}`}, state.restart ? h('div', {class: 'panel between'}, h('span', null, 'Saved. It counts after a restart.'), btn('Restart now', 'restart', {}, 'main slim')) : null, SECTIONS[here][1](state.set)));
}
async function readSettings() {
  const at = state.route.rest[0] ?? 'general', reads = Object.entries(READS[at] ?? (SECTIONS[at] ? {} : READS.general));
  const got = await Promise.all(reads.map(([, path]) => get(path).catch(() => null)));
  reads.forEach(([k], i) => { if (got[i]) state.set[k] = k === 'config' ? got[i].config : got[i]; });
}
const command = async (path, body) => { const {runtime_id} = await get(path); return post(path, {schema_version: 1, expected_runtime_id: runtime_id, command: body}); };
const whole = el => { if (!el.checkValidity() || !/^\d+$/.test(el.value)) throw new Error(`Use a whole number from ${el.min} to ${el.max}.`); return Number(el.value); };
const after = async (el, restart) => { forget(el); if (restart) state.restart = true; await readSettings(); toast('Saved.'); };
const setBackup = async (el, change) => { await post('/api/coordinator/backups', {schema_version: 1, node_id: el.dataset.id, ...change}); await after(el); toast('Saved. Each backup knows within a minute.'); };
ACT.backup = el => setBackup(el, {on: el.value === 'on'});
ACT['backup-up'] = el => setBackup(el, {place: Number(el.dataset.place)});
ACT['backup-see'] = el => setBackup(el, {see: el.value === 'on'});
ACT['takeover-key'] = async () => {
  if (state.set.key?.on && !confirm('Make a new key? The one you have will not open copies made from now on.')) return;
  const {key} = await post('/api/coordinator/takeover-key', {schema_version: 1, on: true});
  dialog('Your takeover key', h('textarea', {readonly: true, rows: 2, 'aria-label': 'Takeover key', value: key}), h('p', null, 'It is shown only now. Write it down and keep it away from this PC.'), h('p', {class: 'soft'}, 'Whoever has it and a copy can take over your network, so give it to nobody else.'), h('div', {class: 'row'}, btn('I have it', 'close', {}, 'main')));
  await readSettings();
};
const STAYS = 'Names, groups, roles, permissions and sign-ins move. Jobs, automations, approvals, open invites and waiting chat messages do not. Nodes that do not have that backup need its address.';
ACT.handover = async el => {
  const to = el.dataset.id;
  if (to && !confirm(`Hand this network over to ${nameOf(to)}? This PC becomes its backup. ${STAYS}`)) return;
  await post('/api/coordinator/handover', {schema_version: 1, ...to ? {to} : {cancel: true}});
  await readSettings();
  toast(to ? `Now say yes on ${nameOf(to)}, within 15 minutes.` : 'Stopped.');
};
ACT.take = async () => {
  if (!confirm(`Make this PC the main coordinator? ${STAYS}`)) return;
  toast('One moment.');
  await post('/api/coordinator/handover', {schema_version: 1, accept: true});
  toast('Done. eef restarts on both PCs, and your nodes connect by themselves.');
};
ACT.become = () => dialog('Become the main coordinator', h('form', {class: 'form', 'data-form': 'become'}, h('label', {class: 'field'}, 'Takeover key', h('input', {name: 'key', required: true, autocomplete: 'off', spellcheck: 'false'})),
  h('label', {class: 'field'}, state.set.key?.mains_copy ? 'Saved copy, only if you want another one than this backup has' : 'Saved copy', h('input', {name: 'copy', type: 'file', accept: '.json', required: !state.set.key?.mains_copy})),
  h('div', {class: 'row'}, h('button', {class: 'btn main'}, 'Look at it'), btn('Cancel', 'close'))));
async function become(form) {
  const file = form.elements.copy.files[0], ask = {schema_version: 1, key: form.elements.key.value.trim()};
  if (file) { try { ask.copy = JSON.parse(await file.text()); } catch { throw new Error('That file is not a saved copy.'); } }
  const found = await post('/api/coordinator/become-main', ask);
  if (!confirm(`This is ${found.coordinator_id} with ${found.nodes} nodes, saved ${ago(found.made_ms, Date.now())}. Make this PC that coordinator? What this one was is kept in a folder. Jobs, automations and open invites do not move.`)) return;
  await post('/api/coordinator/become-main', {...ask, apply: true});
  $('dialog').close();
  toast('Done. eef restarts, and your nodes find it by themselves.');
}
ACT.follow = async el => { await post('/api/coordinator/follow-main', {schema_version: 1, on: el.value === 'true'}); toast('Saved.'); await after(el); };
ACT.passon = async el => { await post('/api/coordinator/follow-main', {schema_version: 1, on: true, pass_on: el.value === 'true'}); await after(el); };
ACT.startup = async el => { await send('PUT', '/api/startup', {enabled: el.value === 'true'}); await after(el); };
ACT.restart = async () => { if (!confirm('Restart the coordinator? Work that runs now may be interrupted. Nodes connect again by themselves.')) return; await post('/api/restart', {}); state.restart = false; toast('Restarting. This page comes back by itself.'); };
ACT['update-check'] = async () => { state.set.update = await post('/api/update/check', {}); toast(state.set.update.last_error ? 'It could not look for updates.' : state.set.update.update_available ? 'There is a new version.' : 'You have the newest version.'); };
// Another node's own eefn looks, checks and installs; it refuses when its
// owner does not let others update it.
ACT['node-update'] = async el => {
  const id = el.dataset.id, name = nameOf(id), version = el.dataset.version;
  const allowed = async work => { try { return await work; }
    catch (error) { throw /updates are not allowed/.test(error.message) ? new Error(`${name} does not let other nodes update it. Its own Permissions page has a switch for that.`) : error; } };
  const ask = async (action, timeout) => (await allowed(post(`/api/node/${encodeURIComponent(id)}/invoke`, {capability: 'node.update', action, params: {}, timeout}))).data;
  if (version) {
    if (!confirm(`Install eefn ${version} on ${name}? It has ${device(id)?.telemetry?.version} now, and is gone for a moment while it restarts.`)) return;
    state.updating = id; render();
    try {
      const done = await allowed(post('/api/update', {node: id, version}));
      toast(done.restart?.completed ? `${name} runs eefn ${version} now.` : `eefn ${version} is installed on ${name}, but it did not come back within a minute.`);
    } finally { state.updating = null; render(); }
    return;
  }
  state.updating = id; render();
  try {
    const now = await ask('status', 15);
    let ready = now.restart_required ? now.installed_version : null;
    if (!ready) {
      const found = await ask('check', 40);
      if (!found.update_available) return toast(found.test_feed_error ? `${name} found nothing newer than ${found.current_version}. Test builds are not announced to it yet.` : `${name} has the newest version, ${found.current_version}.`);
      if (!confirm(`Install eefn ${found.latest_version} on ${name}? It has ${found.current_version} now, and is gone for a moment while it restarts.`)) return;
      ready = (await ask('apply', 130)).new_version;
    } else if (!confirm(`eefn ${ready} is installed on ${name} and waits for a restart. Restart eefn there now?`)) return;
    const back = await post('/api/commands/node/restart', {node_id: id, wait_seconds: 60});
    toast(back.completed ? `${name} runs eefn ${ready} now.` : `eefn ${ready} is installed on ${name}, but it did not come back within a minute.`);
  } finally { state.updating = null; render(); }
};
ACT['update-apply'] = async () => { if (confirm('Install the new version? eef restarts to finish.')) { await post('/api/update/apply', {}); await readSettings(); } };
// The whole file goes back with one value changed. Keys stay out of it: the
// coordinator puts its own back in.
ACT.config = async el => {
  const v = el.type === 'number' ? whole(el) : el.value, {config} = await get('/api/config'), path = el.dataset.id.split('.'), last = path.pop();
  path.reduce((o, k) => o[k] ??= {}, config)[last] = v;
  await send('PUT', '/api/config', {config});
  await after(el, true);
};
ACT.limit = async el => { await command('/api/commands/scheduling', {operation: 'limits', [el.dataset.id]: whole(el)}); await after(el, true); };
ACT['sign-in-remove'] = async el => { if (confirm(`Remove ${nameOf(el.dataset.id)}? It leaves the network now and needs a new invite to come back. A backup coordinator that does not keep this one’s setup has to remove it too.`)) { await command('/api/commands/credentials', {operation: 'revoke', node: el.dataset.id}); await after(el); } };
ACT.legacy = async el => {
  const allow = el.value === 'true';
  el.blur();
  if (!confirm(allow ? 'Let any node in that has the old shared key?' : 'Nodes that only have the old shared key leave the network now. Go on?')) { forget(el); return; }
  await command('/api/commands/credentials', {operation: 'legacy', allow});
  await after(el, allow);
};
ACT['auto-grant'] = async el => { const on = el.value === 'true'; await command('/api/commands/standing-grants', {operation: 'auto', enable: on, disable: !on}); await after(el); };
ACT['grant-revoke'] = async el => { await command('/api/commands/standing-grants', {operation: 'revoke', id: el.dataset.id}); await after(el); };
ACT['principal-revoke'] = async el => { if (confirm('Remove this identity? Its requests are refused from now on.')) { await command('/api/commands/principals', {operation: 'revoke', id: el.dataset.id}); await after(el); } };
// Every setting has a value: the one set here, or the one it gets from the
// level above, like a channel in its category. Reset follows the level above.
function settingRow(target, own, section_, [id, label, kind, range]) {
  const at = `${target}/${section_}/${id}`, mine = own?.[section_]?.[id], above = inherited(state.groups, target, section_, id);
  const say = v => (Array.isArray(kind) ? kind.find(([k]) => k === String(v))?.[1] : null) ?? String(v), from = above.group ? `From the group ${above.group}` : above.from === 'network' ? 'From every node' : null;
  const has = target.startsWith('node:') && section_ === 'busy' ? limitOf(device(target.slice(5))?.telemetry?.local_usage?.limits, id) : undefined, counts = mine ?? above.value;
  const props = {'data-on': 'setting', 'data-section': section_, 'data-id': id, 'data-key': at, 'aria-label': label};
  return h('div', {class: 'option', 'data-key': `row-${at}`}, h('span', null, label, range ? h('small', null, kind) : null,
    h('small', null, mine === undefined ? from : h('span', null, 'Set here ', h('button', {type: 'button', class: 'link', 'data-do': 'setting-reset', 'data-section': section_, 'data-id': id, 'data-key': `reset-${at}`, 'aria-label': `Reset ${label}`}, 'Reset'))),
    has !== undefined && counts !== undefined && String(has) !== String(counts) ? h('small', {class: 'warn'}, `This node has ${say(has)} now`) : null),
    range ? h('input', {...props, type: 'number', min: range[0], max: range[1], placeholder: above.value === undefined ? '' : String(above.value), value: mine ?? ''})
      : h('select', props, options(counts === undefined ? [['', ''], ...kind] : kind, String(counts ?? ''))));
}
// What a target may do on the network. It counts at once, unlike the settings.
const mayKey = target => target === 'network' ? 'everyone' : target.startsWith('node:') ? target : `group:${target}`;
function maySection(target) {
  const r = state.roles;
  if (!r?.group_permissions) return null;
  const own = target === 'network' ? r.everyone : target.startsWith('node:') ? r.node_permissions[target.slice(5)] : r.group_permissions[target], id = mayKey(target);
  return section('What it may do on the network', h('div', null, r.permissions.filter(p => MAY[p.id]).map(p => {
    const mine = own?.[p.id], above = mayInherit(r, state.groups?.groups?.groups, target, p.id), at = `${id}/${p.id}`, value = mine ?? above.value;
    const from = {default: null, roles: 'Not set: the roles of each node decide', group: `From the group ${above.name}`, role: `From the role ${above.name}`, everyone: 'From every node'}[above.from];
    return h('div', {class: 'option', 'data-key': `may-${at}`}, h('span', null, MAY[p.id][0], h('small', null, mine === undefined ? from : h('span', null, 'Set here ', h('button', {type: 'button', class: 'link', 'data-do': 'may-reset', 'data-id': id, 'data-permission': p.id, 'data-key': `may-reset-${at}`, 'aria-label': `Reset ${MAY[p.id][0]}`}, 'Reset')))),
      h('select', {'data-on': 'role-set', 'data-id': id, 'data-permission': p.id, 'data-key': `may-set-${at}`, 'aria-label': MAY[p.id][0]}, options([...(value === undefined ? [['', '']] : []), ...p.choices.map(c => [c, says(p, c)])], value ?? '')));
  })), h('p', {class: 'soft small'}, 'This counts at once. What may happen on a node itself, such as its camera, files and programs, is set only at that node.'));
}
// What modules may ask of other nodes from here, and what may be done here.
const DOES = {'system.info': 'See how a node is', 'system.ping': 'Check that a node answers', 'notify.show': 'Show a notice', 'node.busy': 'Mark a node as in use', 'filesystem.read': 'Read files', 'filesystem.write': 'Write files', 'process.exec': 'Run programs', 'application.control': 'Open and close apps', launch_application: 'Open apps', 'http.request': 'Use the internet', 'network.wol': 'Wake a PC', 'llm.infer': 'Use your models', 'vlm.analyze': 'Let your models look at pictures', 'stt.transcribe': 'Turn speech into text', 'tts.speak': 'Speak out loud', 'audio.capture': 'Listen with the microphone', 'audio.play': 'Play sound', 'camera.capture': 'Use the camera', 'screen.capture': 'Look at the screen', 'input.control': 'Use mouse and keyboard'};
const can = command => DOES[command] ?? words(command), LETS = {allow: 'Allow', ask: 'Ask me', off: 'Off'};
const ownNode = id => state.lists?.nodes?.find(n => n.node_id === id)?.own ?? about(id).trust !== 'borrowed';
function commandSections(target) {
  const l = state.lists;
  if (!l?.nodes) return null;
  const node = target.startsWith('node:') ? target.slice(5) : null, set = target === 'network' ? l.everyone : node ? l.node_lists[node] : l.groups[target], id = mayKey(target);
  const from = {default: () => null, nodes: () => 'Not set: each node keeps what it has', group: a => `From the group ${a.name}`, everyone: () => 'From every node', borrowed: () => 'Borrowed: off until you open it'};
  const modules = [...new Set([...Object.keys(l.modules ?? {}), ...Object.keys(set ?? {})])].sort();
  if (!modules.length) return null;
  const row = (module, command) => {
    const mine = set?.[module]?.[command], above = commandInherit(l, state.groups?.groups?.groups, target, ownNode(node), module, command), at = `${id}/${module}/${command}`, value = mine ?? above.value;
    const data = {'data-id': id, 'data-module': module, 'data-command': command};
    return h('div', {class: 'option', 'data-key': `can-${at}`}, h('span', null, can(command), h('small', null, mine === undefined ? from[above.from](above) : h('span', null, 'Set here ', h('button', {type: 'button', class: 'link', 'data-do': 'can-reset', ...data, 'data-key': `can-reset-${at}`, 'aria-label': `Reset ${can(command)}`}, 'Reset')))),
      h('select', {'data-on': 'can-set', ...data, 'data-key': `can-set-${at}`, 'aria-label': `${can(command)}, for ${called(module)}`}, options([...(value === undefined ? [['', '']] : []), ...Object.entries(LETS)], value ?? '')));
  };
  const there = l.nodes.find(n => n.node_id === node), said = Object.entries(there?.on_it?.modules ?? {}).flatMap(([module, list]) => Object.entries(list).map(([c, v]) => `${can(c)}: ${LETS[v]} (${called(module)})`));
  return [section(node ? 'What its modules may do on your other nodes' : 'What modules may do on other nodes', modules.map(module => h('details', {'data-key': `can-${id}-${module}`}, h('summary', null, h('strong', null, called(module)), h('small', {class: 'soft'}, ` ${Object.keys(set?.[module] ?? {}).length || 'nothing'} set here`)), h('div', null, commandsOf(l, module).map(c => row(module, c))))), h('p', {class: 'soft small'}, 'Ask me: each job waits for your yes. The other node has a list too, and the stricter answer counts.')),
    there ? section('What modules may do on this node', h('p', {class: 'small'}, there.on_it?.closed ? 'Its list cannot be read, so nothing is open.' : !there.on_it ? 'Its version does not have a list yet, so you are asked each time.' : said.length ? said.join(' · ') : 'You are asked each time.'), h('p', {class: 'soft small'}, 'Only the person at that node changes this.')) : null];
}
const changeLists = async change => { state.lists = await post('/api/commands/module-commands', change); toast('Saved.'); };
const freely = (id, module, command) => confirm(`${called(module)} on ${id === 'everyone' ? 'every node of yours' : id.startsWith('node:') ? nameOf(id.slice(5)) : 'the nodes in this group'} will do this on other nodes that allow it too, without asking you: ${can(command)}. Go on?`);
ACT['can-set'] = async el => {
  const {id, module, command} = el.dataset, choice = el.value || null;
  el.blur();
  if (choice !== 'allow' || freely(id, module, command)) await changeLists({set: {id, module, command, choice}});
  forget(el);
};
ACT['can-reset'] = async el => {
  const {id, module, command} = el.dataset, node = id.startsWith('node:') ? id.slice(5) : null;
  if (node && commandInherit(state.lists, state.groups?.groups?.groups, id, ownNode(node), module, command).value === 'allow' && !freely(id, module, command)) return;
  await changeLists({set: {id, module, command}});
};
// What eef refused, the last one last and repeats on one line.
const refused = () => (state.lists?.refused ?? []).map(t => [t.last_ms, `${called(t.module)} on ${nameOf(t.node_id)}: ${t.command ? can(t.command) : 'something no module may do'}${t.count > 1 ? ` (${t.count} times)` : ''}`]).sort((a, b) => a[0] - b[0]);
// Anything that would let a node work without asking says so first. `node`
// gets what its groups and roles say, or `groups` when that is about to change.
const worksAlone = (node, groups = state.groups?.groups?.groups) => state.roles?.group_permissions && mayInherit(state.roles, groups, `node:${node}`, 'work').value === 'allow';
const goAhead = who => confirm(`${who} will run work on your nodes without asking you. Go on?`);
ACT['may-reset'] = async el => {
  const {id, permission} = el.dataset, node = id.startsWith('node:') ? id.slice(5) : null;
  if (permission === 'work' && node && state.roles.node_permissions[node]?.work !== 'allow' && worksAlone(node) && !goAhead(nameOf(node))) return;
  await changeRoles({set: {id, permission}});
};
// Like a channel and its category: synced, or how many settings differ.
function syncLine(target) {
  const node = target.startsWith('node:') ? target.slice(5) : null;
  if (!node || !state.groups?.defaults) return null;
  const mine = (state.groups.groups?.groups ?? []).filter(g => g.members?.includes(node)), above = mine.length > 1 ? 'its groups' : mine.length ? `the group ${mine[0].name}` : 'every node';
  const n = differs(state.groups, node, device(node)?.telemetry?.local_usage?.limits).length + mayDiffers(state.roles, state.groups.groups?.groups, node).length + commandDiffers(state.lists || null, state.groups.groups?.groups, node, ownNode(node)).length;
  return h('div', {class: 'panel between', 'data-key': 'sync'}, h('span', null, n ? `${n === 1 ? '1 thing differs' : `${n} things differ`} from ${above}` : `Synced with ${above}`, h('small', null, 'Permissions, and functions that are on or off. Volume, position and limits are its own.')), n ? btn('Sync now', 'sync-node', {'data-id': node}, 'slim') : null);
}
function nodeSettings() {
  const groups = state.groups?.groups, target = state.settingsFor, own = presetOf(target);
  return [h('label', {class: 'field'}, 'Settings for', h('select', {'data-on': 'settings-for'}, options([['network', 'every node'], ...(groups?.groups ?? []).map(g => [g.id, `the group ${g.name}`]), ...devices().map(d => [`node:${d.node_id}`, d.name])], target))),
    syncLine(target), target.startsWith('node:') && state.roles?.roles.length ? section('Roles', roleChips(target.slice(5))) : null, maySection(target), commandSections(target), SETTINGS.map(([title, key, list]) => section(title, h('div', null, list.map(s => settingRow(target, own, key, s))))), h('div', {class: 'row'}, btn('Send to the connected nodes', 'send-settings', {}, 'main')), state.sent ? h('div', {class: 'panel'}, state.sent.map(t => h('p', null, t))) : null, h('p', {class: 'soft small'}, 'One node wins over its groups, and groups win over every node. Each node decides whether it takes settings from here.')];
}
ACT['settings-for'] = el => { state.settingsFor = el.value; state.sent = null; el.blur(); render(); };
ACT.setting = async el => {
  const raw = el.value.trim(), v = raw === '' ? undefined : raw === 'true' ? true : raw === 'false' ? false : el.type === 'number' ? Number(raw) : raw;
  if (el.type === 'number' && (!el.checkValidity() || typeof v === 'number' && !Number.isInteger(v))) throw new Error(`Use a whole number from ${el.min} to ${el.max}.`);
  await changeGroups({preset: {target: state.settingsFor, preset: presetWith(presetOf(state.settingsFor), el.dataset.section, el.dataset.id, v)}});
  forget(el);
  toast('Saved. Send it to the nodes when you are ready.');
};
ACT['setting-reset'] = async el => {
  await changeGroups({preset: {target: state.settingsFor, preset: presetWith(presetOf(state.settingsFor), el.dataset.section, el.dataset.id, undefined)}});
  toast('Reset. Send it to the nodes when you are ready.');
};
ACT['sync-node'] = async el => {
  const id = el.dataset.id;
  if (!confirm(`Give ${nameOf(id)} the permissions and functions of the levels above? This also counts for functions changed at that node. Its volume, position and limits stay.${(state.roles?.node_permissions?.[id]?.work ?? 'allow') !== 'allow' && worksAlone(id) ? ' It will run work on your nodes without asking you.' : ''}${commandDiffers(state.lists || null, state.groups?.groups?.groups, id, ownNode(id)).length ? ' What its modules may do on other nodes changes too.' : ''}`)) return;
  if (state.roles?.node_permissions?.[id]) await changeRoles({sync: {node: id}});
  if (state.lists?.node_lists?.[id]) await changeLists({sync: {node: id}});
  await changeGroups({sync: {node: id}});
  await ACT['send-settings']();
};
ACT['send-settings'] = async () => {
  const r = await post('/api/commands/node-groups/apply', state.settingsFor.startsWith('node:') ? {node: state.settingsFor.slice(5)} : {});
  state.sent = (r.nodes ?? []).map(n => `${nameOf(n.node_id)}: ${(n.requests ?? []).map(q => words(q.outcome)).join(', ') || 'nothing to send'}`);
  if (!state.sent.length) state.sent = ['No node is connected.'];
};

// ---- roles: what each node may do to the network, highest first
const MAY = {work: ['Run work on other nodes', 'Allow: the role is your yes, on nodes that are yours. Ask me: you approve each time.'], chat: ['Chat', 'Read and send messages.'], automations: ['Make automations', 'Save them; they still need your approval.'], nodes: ['Rate nodes', 'Through a signed request with a standing grant.'], events: ['Read the log', 'When nodes come and go, and what changed. Never messages, files or what a job was about.'], ask_models: ['Use models of other nodes', 'Allow: ask nodes that are yours and let roles decide on their Models page. They can read what is asked.']};
const SAYS = {allow: 'Allow', ask: 'Ask me', no: 'No'}, says = (p, c) => p.id === 'ask_models' && c === 'ask' ? 'As each node says' : SAYS[c];
const roleColour = role => role?.color === undefined || role.color === null ? null : `var(--c${role.color})`;
const rolesOf = id => (state.roles?.roles ?? []).filter(r => r.members.includes(id));
const dot = role => h('i', {class: 'dot', vars: {background: roleColour(role) ?? 'var(--edge)'}});
// The roles of a node, each with a way to take it off, and one to add more.
function roleChips(node) {
  const mine = rolesOf(node), rest = (state.roles?.roles ?? []).filter(r => !mine.includes(r));
  return h('div', {class: 'row', 'data-key': `chips-${node}`}, mine.map(r => h('span', {class: 'chip', 'data-key': r.id}, dot(r), r.name, h('button', {type: 'button', class: 'off', 'data-do': 'role-take', 'data-id': r.id, 'data-node': node, 'aria-label': `Take the role ${r.name} from ${nameOf(node)}`}, '×'))),
    rest.length ? pick('role-add', '', [['', 'Add a role'], ...rest.map(r => [r.id, r.name])], {'data-id': node, class: 'add', 'aria-label': `Add a role to ${nameOf(node)}`}) : null);
}
const ORDER = ['no', '', 'ask', 'allow'];
const ROLE_TABS = {display: 'Display', permissions: 'Permissions', members: 'Members'};
function rolesPage() {
  const r = state.roles;
  if (!r) return none('This coordinator does not know roles yet. They come with its next version.');
  const role = r.roles.find(x => x.id === state.role) ?? null, id = role?.id ?? 'everyone', at = r.roles.indexOf(role), set = role ? role.permissions : r.everyone, tab = role ? state.roleTab : 'permissions';
  const item = (x, name, count) => h('button', {type: 'button', 'data-do': 'role', 'data-id': x?.id ?? 'everyone', 'data-key': x?.id ?? 'everyone', 'data-role': x?.id ?? null, draggable: x ? 'true' : null, class: x && state.dragOver === x.id ? 'over' : null, 'aria-pressed': String((x?.id ?? 'everyone') === id)}, h('span', {class: 'between'}, h('span', {class: 'row'}, dot(x), h('strong', null, name)), h('small', {class: 'soft'}, String(count))));
  const choices = p => ORDER.filter(c => c ? p.choices.includes(c) : role).map(c => h('button', {type: 'button', 'data-do': 'role-pick', 'data-id': id, 'data-permission': p.id, 'data-choice': c, 'data-key': c || 'unset', 'aria-pressed': String((set[p.id] ?? (role ? '' : p.default)) === c)}, c ? says(p, c) : 'Not set'));
  const nodeRow = (d, act, text) => h('li', {'data-key': d.node_id}, h('span', {class: 'row'}, statusDot(d), d.name), btn(text, act, {'data-id': id, 'data-node': d.node_id, 'aria-label': `${text} ${d.name}`}, 'slim'));
  const has = role ? devices().filter(d => role.members.includes(d.node_id)) : [], others = role ? devices().filter(d => !role.members.includes(d.node_id)) : [];
  const TABS = {
    display: () => [h('label', {class: 'field'}, 'Role name', h('input', {id: 'role-name', maxlength: 64, 'data-on': 'role-name', 'data-id': id, 'data-key': `name-${id}`, value: role.name})),
      h('fieldset', {class: 'colours'}, h('legend', null, 'Colour'), [null, ...Array(8).keys()].map(c => h('input', {type: 'radio', name: `color-${id}`, value: String(c ?? ''), 'data-on': 'role-colour', 'data-id': id, 'data-key': `c${c}`, 'aria-label': c === null ? 'No colour' : `Colour ${c + 1}`, vars: {background: c === null ? 'var(--edge)' : `var(--c${c})`}, checked: c === (role.color ?? null)}))),
      typeof role.separate === 'boolean' ? h('label', {class: 'tick'}, h('input', {type: 'checkbox', 'data-on': 'role-separate', 'data-id': id, 'data-key': `apart-${id}`, checked: role.separate}), h('span', null, 'Show its nodes separately', h('small', {class: 'soft block'}, 'Under the role’s name in the list on the right.'))) : null,
      h('div', {class: 'row'}, btn('Move up', 'role-move', {'data-id': id, 'data-place': at - 1, disabled: at === 0}, 'slim'), btn('Move down', 'role-move', {'data-id': id, 'data-place': at + 1, disabled: at === r.roles.length - 1}, 'slim'), btn('Delete role', 'role-delete', {'data-id': id}, 'slim bad'))],
    permissions: () => [h('div', null, r.permissions.filter(p => MAY[p.id]).map(p => h('div', {class: 'option', 'data-key': `${id}/${p.id}`}, h('span', null, MAY[p.id][0], h('small', null, MAY[p.id][1])), h('div', {class: 'seg', role: 'group', 'aria-label': MAY[p.id][0]}, choices(p))))),
      h('p', {class: 'soft small'}, role ? 'Not set: the roles below this one decide.' : 'This counts for every node without a role that says otherwise, the one on the coordinator too.'),
      h('p', {class: 'soft small'}, 'Each node still decides what may happen on it. A role never opens its camera, files or settings.')],
    members: () => [has.length ? h('ul', {class: 'list'}, has.map(d => nodeRow(d, 'role-take', 'Remove'))) : none('No node has this role yet.'), others.length ? section('Add nodes', h('ul', {class: 'list'}, others.map(d => nodeRow(d, 'role-give', 'Add')))) : null],
  };
  return h('div', {class: 'page roles'}, h('div', {class: 'stack'}, h('nav', {class: 'talks', 'aria-label': 'Roles'}, r.roles.map(x => item(x, x.name, x.members.length)), item(null, 'Everyone', devices().length)), h('p', {class: 'soft small'}, r.roles.length > 1 ? 'Drag a role to move it. The highest one that says something decides.' : 'The highest role that says something decides. Everyone comes last.')),
    h('div', {class: 'stack', 'data-key': `role-${id}-${tab}`}, h('h2', null, role ? h('span', {class: 'row'}, dot(role), role.name) : 'Everyone'),
      role ? h('div', {class: 'tabs', role: 'group', 'aria-label': 'Role settings'}, Object.entries(ROLE_TABS).map(([k, t]) => h('button', {type: 'button', 'data-do': 'role-tab', 'data-id': k, 'data-key': k, 'aria-pressed': String(k === tab)}, k === 'members' ? `${t} (${role.members.length})` : t))) : null, TABS[tab]()));
}
const changeRoles = async change => { state.roles = await post('/api/commands/roles', change); const n = state.roles.withdrawn_plans?.length; toast(n ? `Saved. ${plural(n, 'approved request')} that had not started ${n === 1 ? 'was' : 'were'} cancelled.` : 'Saved.'); };
const roleOf = id => state.roles?.roles.find(r => r.id === id);
const editRole = (id, change) => { const {name, color, separate} = roleOf(id); return changeRoles({edit: {id, name, color: color ?? null, ...(typeof separate === 'boolean' ? {separate} : {}), ...change}}); };
const setRole = async (id, permission, choice) => {
  if (permission === 'work' && choice === 'allow' && !goAhead(id === 'everyone' ? 'Every node' : id.startsWith('node:') ? nameOf(id.slice(5)) : id.startsWith('group:') ? 'Nodes in this group' : 'Nodes with this role')) return;
  await changeRoles({set: {id, permission, choice}});
};
const giveRole = async (id, node) => { if (roleOf(id)?.permissions.work !== 'allow' || goAhead(nameOf(node))) await changeRoles({give: {id, node}}); };
ACT.role = el => { state.role = el.dataset.id; };
ACT['role-tab'] = el => { state.roleTab = el.dataset.id; };
ACT['role-new'] = async () => {
  const id = roleId('new role', state.roles.roles);
  await changeRoles({create: {id, name: 'new role'}});
  Object.assign(state, {role: id, roleTab: 'display'});
  setTimeout(() => $('role-name')?.select(), 60);
};
ACT['role-name'] = async el => { const name = el.value.trim(); if (name && name !== roleOf(el.dataset.id)?.name) await editRole(el.dataset.id, {name}); forget(el); };
ACT['role-colour'] = async el => { await editRole(el.dataset.id, {color: el.value === '' ? null : Number(el.value)}); forget(el); };
ACT['role-separate'] = async el => { await editRole(el.dataset.id, {separate: el.checked}); forget(el); };
ACT['role-move'] = el => changeRoles({move: {id: el.dataset.id, place: Number(el.dataset.place)}});
ACT['role-delete'] = async el => { if (confirm('Delete this role? Its nodes go by their other roles.')) { await changeRoles({delete: {id: el.dataset.id}}); state.role = 'everyone'; } };
ACT['role-pick'] = el => setRole(el.dataset.id, el.dataset.permission, el.dataset.choice || null);
ACT['role-set'] = async el => { const choice = el.value || null; el.blur(); await setRole(el.dataset.id, el.dataset.permission, choice); forget(el); };
ACT['role-give'] = el => giveRole(el.dataset.id, el.dataset.node);
ACT['role-take'] = el => changeRoles({take: {id: el.dataset.id, node: el.dataset.node}});
ACT['role-add'] = async el => { const id = el.value; el.blur(); if (id) await giveRole(id, el.dataset.id); forget(el); };
// Dragging a role in the list; Move up and Move down do the same by keyboard.
const dragOver = id => { if (state.dragOver !== id) { state.dragOver = id; render(); } };
const roleAt = e => e.target.closest?.('[data-role]')?.dataset.role;
addEventListener('dragstart', e => { const id = roleAt(e); if (!id) return; state.drag = id; e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', roleOf(id)?.name ?? id); });
addEventListener('dragover', e => { const id = state.drag && roleAt(e); if (id) e.preventDefault(); if (state.drag) dragOver(id && id !== state.drag ? id : null); });
addEventListener('drop', e => { const id = state.drag, to = id && roleAt(e); if (!to) return; e.preventDefault(); if (to !== id) act(() => changeRoles({move: {id, place: state.roles.roles.findIndex(r => r.id === to)}}), null); });
addEventListener('dragend', () => { state.drag = null; dragOver(null); });

// ---- invites: who may join, how often, until when, and with which role
const LASTS = [['30', '30 minutes'], ['60', '1 hour'], ['360', '6 hours'], ['720', '12 hours'], ['1440', '1 day'], ['10080', '7 days'], ['0', 'Never']];
const TIMES = [...[1, 5, 10, 25, 50, 100].map(n => [String(n), n === 1 ? '1 use' : `${n} uses`]), ['0', 'No limit']];
const ends = x => x.expires_ms >= 253402300799000 ? 'never' : when(x.expires_ms);
const ENDED = {used: 'Used up', cancelled: 'Revoked', expired: 'Ended'};
function invitesPage() {
  const s = state.invites;
  if (!s) return none('Reading…');
  if (s.error) return none(`Invites are not available: ${s.error}`);
  const uses = x => x.uses ?? (x.used_by ? [{node_id: x.used_by}] : []), joined = x => uses(x).length ? h('small', {class: 'block'}, listed(uses(x).map(u => nameOf(u.node_id)))) : null;
  const role = x => { const r = x.role && roleOf(x.role); return h('td', null, r ? h('span', {class: 'chip'}, dot(r), r.name) : '–'); }, name = x => h('th', {scope: 'row'}, x.label || (x.node_id ? `For ${nameOf(x.node_id)}` : 'An invite'));
  const open = s.invites.filter(x => x.state === 'open'), over = s.invites.filter(x => x.state !== 'open').slice(0, 20);
  return h('div', {class: 'page'}, table(['Invite', 'Role', 'Uses', 'Ends', ''], open.map(x => h('tr', {'data-key': x.invite_id}, name(x), role(x), h('td', {class: 'wrap'}, x.max_uses === 0 ? String(uses(x).length) : `${uses(x).length} of ${x.max_uses ?? 1}`, joined(x)), h('td', null, ends(x)), h('td', null, btn('Revoke', 'invite-cancel', {'data-id': x.invite_id, 'aria-label': `Revoke ${x.label || 'this invite'}`}, 'slim')))), 'No invite is open. Press Invite people to make one.'),
    over.length ? section('Earlier', table(['Invite', 'Role', 'Joined', 'State'], over.map(x => h('tr', {'data-key': x.invite_id, class: 'away'}, name(x), role(x), h('td', {class: 'wrap'}, listed(uses(x).map(u => nameOf(u.node_id))) || 'nobody'), h('td', null, ENDED[x.state] ?? words(x.state)))))) : null,
    h('p', {class: 'soft small'}, 'Revoking an invite keeps who already joined. Removing a node also revokes the open invite it came with.'));
}
ACT.invite = () => dialog('Invite people', h('form', {class: 'form', 'data-form': 'invite'},
  elsewhere() ? h('p', null, h('strong', null, 'This is your backup coordinator.'), ' Whoever joins here is not in your network. To add someone to it, make the invite on the dashboard of your main coordinator. Use this one only for a node that should also have this backup.') : null,
  h('label', {class: 'field'}, 'Expires after', h('select', {name: 'minutes'}, options(LASTS, '1440'))), h('label', {class: 'field'}, 'Max uses', h('select', {name: 'uses'}, options(TIMES, '1'))),
  state.roles?.roles.length ? h('label', {class: 'field'}, 'Role they get', h('select', {name: 'role'}, options([['', 'No role'], ...state.roles.roles.map(r => [r.id, r.name])], ''))) : null,
  h('label', {class: 'field'}, 'Name of this invite (only you see it)', h('input', {name: 'label', maxlength: 64})),
  h('p', {class: 'soft small'}, 'They install the eef node, then open the link there, or paste the invite on its Network page. A new node starts as borrowed: nothing runs on it unless you name it.'),
  h('div', {class: 'row'}, h('button', {class: 'btn main'}, 'Make the invite'), btn('Cancel', 'close'))));
ACT['invite-cancel'] = async el => { state.invites = await command('/api/commands/invites', {operation: 'cancel', id: el.dataset.id}); toast('Revoked.'); };
const light = matchMedia('(prefers-color-scheme: light)');
function theme() { const t = stored('eef.workbench.theme', 'dark'); document.documentElement.dataset.theme = t === 'light' || t === 'system' && light.matches ? 'light' : 'dark'; }
ACT.theme = el => { store('eef.workbench.theme', el.value); theme(); };
light.addEventListener('change', theme);

// ---- pages: {id, title, build(rest), actions(rest), count, heading(rest)}
const PAGES = [
  {id: 'home', title: 'Home', build: () => blocks('home'), actions: () => [btn('Arrange', 'edit')]},
  {id: 'nodes', title: 'Nodes', count: () => devices().length || '', build: ([id]) => id ? nodePage(id) : nodesPage(), actions: ([id]) => id ? nodeActions(id) : [btn('Add a node', 'invite', {}, 'main')], heading: ([id]) => id && device(id) ? [nameOf(id), nodeState(device(id))] : null},
  {id: 'network', title: 'Network', build: networkPage, actions: () => [btn('Add a node', 'invite', {}, 'main')]},
  {id: 'roles', title: 'Roles', when: () => state.roles, build: rolesPage, actions: () => state.roles ? [btn('New role', 'role-new', {}, 'main')] : []},
  {id: 'invites', title: 'Invites', build: invitesPage, actions: () => [btn('Invite people', 'invite', {}, 'main')]},
  {id: 'jobs', title: 'Activity', count: () => jobs().filter(g => g.status === 'running').length || '', build: ([id]) => id ? jobPage(id) : jobsPage(), actions: ([id]) => id ? [state.graphs.find(g => g.graph_id === id)?.status === 'running' ? btn('Stop', 'stop', {'data-id': id}, 'main') : null] : [], heading: ([id]) => id ? [titled(state.graphs.find(g => g.graph_id === id) ?? {graph_id: id}), 'Job'] : null},
  {id: 'log', title: 'Log', when: () => state.log !== false, build: logPage},
  {id: 'models', title: 'Models', build: modelsPage, actions: () => [btn('Ask a model', 'new-job', {}, 'main')]},
  {id: 'chat', title: 'Chat', count: () => state.chat?.enabled === false ? 'off' : chatList(state.chat).reduce((n, c) => n + (c.unread ?? 0), 0) || '', build: chatPage},
  {id: 'notices', title: 'Notices', build: noticesPage},
  {id: 'modules', title: 'Modules', build: modulesPage},
  {id: 'settings', title: 'Settings', build: settingsPage},
];
const pageLink = p => routeTo(...p.id.split('/'));
// What only the main itself can use is left out when a backup looks at it.
if (MAIN) for (let i = PAGES.length; i--;) if (['chat', 'notices', 'invites', 'settings'].includes(PAGES[i].id)) PAGES.splice(i, 1);
const modulePages = () => MAIN ? [] : views().pages.map(v => ({id: `modules/${v.module}/${v.id}`, title: v.title, build: () => h('div', {class: 'page'}, frame(v)), heading: () => [v.title, `Added by ${v.module}`]}));

// ---- what programs of modules on this PC show, such as eve. They describe it
// in blocks (docs/MODULE-LINK.md) and this draws it; none of it is their code.
const ask = (operation, fields = {}) => post('/api/commands/module-views', {operation, ...fields});
const showPages = () => state.shows.map(p => ({id: `modules/${p.module}/now`, title: p.title, count: () => p.badge, build: () => showPage(p.module), heading: () => [p.title, `Module ${p.module}`]}));
const showing = () => { const {page} = state.route, [module, at] = state.route.rest; return page === 'modules' && at === 'now' ? module : null; };
const pressed = (module, b) => btn(b.label, 'show-do', {'data-module': module, 'data-name': b.name, 'data-value': b.value, 'data-key': `${b.name}-${b.value}`}, `slim${{main: ' main', remove: ' warn'}[b.kind] ?? ''}`);
const SHOWN = {
  heading: b => h('h2', null, b.text),
  text: b => h('p', {class: b.quiet ? 'soft lines' : 'lines'}, b.text),
  thread: b => h('ol', {class: 'log', 'data-key': 'log'}, b.entries.length ? b.entries.map(e => h('li', {class: e.mine ? 'mine' : e.from ? null : 'event', 'data-key': e.id}, e.from ? h('small', null, [e.from, e.at_ms ? clock(e.at_ms) : null].filter(Boolean).join(', ')) : null, e.text)) : h('li', {class: 'event'}, 'Nothing yet.')),
  list: (b, m) => h('ul', {class: 'list'}, b.items.map(i => h('li', {'data-key': i.id}, h('span', null, i.title, i.text ? h('small', null, i.text) : null), h('span', {class: 'row'}, i.buttons.map(x => pressed(m, x)))))),
  buttons: (b, m) => h('div', {class: 'row'}, b.buttons.map(x => pressed(m, x))),
  ask: (b, m) => h('form', {class: 'say', 'data-form': 'show', 'data-module': m, 'data-name': b.name, 'data-key': `ask-${b.name}`}, h('textarea', {name: 'text', rows: 1, maxlength: 4096, required: true, 'aria-label': b.label, placeholder: b.label}), h('button', {class: 'btn main'}, b.button)),
};
function showPage(module) {
  const s = state.shown?.module === module ? state.shown : null;
  if (!s) return none('Reading…');
  return h('div', {class: 'shows'}, s.view ? s.view.blocks.map((b, i) => h('div', {class: b.type === 'thread' ? 'fill' : null, 'data-key': `${b.type}-${i}`}, SHOWN[b.type]?.(b, module) ?? none('This needs a newer dashboard.'))) : none('It is not running now.'));
}
ACT['show-do'] = el => ask('do', {module: el.dataset.module, name: el.dataset.name, value: el.dataset.value ?? ''});
// While such a page is open, one question stays open until there is news.
let following = null;
async function follow() {
  const module = showing();
  if (!module || following === module) return;
  following = module;
  while (showing() === module && document.visibilityState === 'visible') {
    const after = state.shown?.module === module ? state.shown.revision : null;
    try { const next = await ask('show', {module, after}); if (!Number.isFinite(next.revision)) throw new Error('no eef node here'); if (showing() !== module) break; if (next.revision !== after) { state.shown = next; render(); } } catch { await new Promise(done => setTimeout(done, 3000)); }
  }
  if (following === module) following = null;
}

// ---- the page itself
// The address stays short: this page is what / opens while it is the chosen
// dashboard, and a node's page is named after the node, also after a rename.
let nodeAt = {};
function route() {
  let {page, rest} = state.route;
  // A page that a module adds is under that module: #modules/its.id/page.
  if (page === 'modules' && rest.length > 1) [page, rest] = [[page, ...rest.slice(0, 2)].join('/'), rest.slice(2)];
  if (page === 'nodes' && rest[0]) {
    const [key] = rest, named = devices().filter(d => d.name === key);
    const id = device(key)?.node_id ?? (nodeAt.key === key && device(nodeAt.id) ? nodeAt.id : named.length === 1 ? named[0].node_id : null);
    if (id) {
      const hash = nodeLink(id);
      if (location.hash !== hash) window.history.replaceState(null, '', hash);
      state.route = parseRoute(hash);
      nodeAt = {key: state.route.rest[0], id};
      rest = [id];
    }
  }
  if (state.ui?.active === 'eef.workbench' && location.pathname !== '/') window.history.replaceState(null, '', `/${location.hash}`);
  return {page, rest};
}
let shown = '', spareSince = [null, 0];
// ---- two coordinators: what this one says about itself, and its button
const SPARE = {
  spare: [() => `Everything is connected. The coordinator on this PC is your backup, and your nodes are with the main one, so change roles, invites and settings of the network there. ${state.status.coordinator?.follows ? 'This one copies names, groups and roles from it.' : 'What you change here counts only while this one stands in. Settings can keep both the same.'}`],
  'standing in': [() => 'The main coordinator is not answering, so this backup stands in. Your nodes go back by themselves when it is there again. If it stays off, take over here.', 'Take over'],
  'in charge': [() => 'This backup took over and is in charge now. To go back, open the dashboard of the main coordinator and press Take charge again.'],
  replaced: [() => 'Another coordinator took over, and your nodes are with it. Take charge again here to bring them back.', 'Take charge again'],
};
ACT['take-charge'] = async () => {
  const back = spareSince[0] === 'replaced';
  if (!confirm(back ? 'Take charge again? Your nodes come back here. A job that runs on the other coordinator now is cut off.' : 'Take over? Your nodes stay here, also when the main coordinator is back, until you press Take charge again there. Do this only when the main one is really off.')) return;
  const now = await get('/api/coordinator/epoch');
  await post('/api/coordinator/epoch', {schema_version: 1, expected_epoch: now.epoch});
  toast(back ? 'Your nodes come back within a few seconds.' : 'This coordinator is in charge now.');
};
// On a narrow screen the pages are behind this button.
const menu = open => { $('side').classList.toggle('open', open); $('menu').setAttribute('aria-expanded', String(open)); };
$('menu').addEventListener('click', () => menu(!$('side').classList.contains('open')));
// ---- the nodes beside every page: a dot for free, in use or offline
const statusDot = d => h('i', {class: `state ${kind(d)}`});
const doing = d => {
  const work = d.connected ? [...new Set(runningOn(d.node_id).map(r => r.job))] : [];
  return goes(d) ? kindWord(d) : !d.connected ? `Last heard ${ago(d.last_seen_ms, Date.now())}` : work.length ? `Working on ${work.length === 1 ? work[0] : `${work.length} things`}` : [isHub(d) ? 'Coordinator' : null, kindWord(d)].filter(Boolean).join(', ');
};
function flock() {
  const here = route().page === 'nodes' ? route().rest[0] : null;
  const list = [...devices()].sort((a, b) => isHub(b) - isHub(a) || String(a.name).localeCompare(String(b.name)));
  const group = (title, of) => of.length ? h('div', {'data-key': title}, h('h3', null, `${title}, ${of.length}`), h('ul', null, of.map(d => h('li', {'data-key': d.node_id},
    h('button', {type: 'button', class: d.connected ? null : 'away', 'data-do': 'card', 'data-id': d.node_id, 'aria-expanded': String(state.card === d.node_id), 'aria-current': here && (here === d.node_id || here === d.name) ? 'true' : null}, statusDot(d), h('span', null, h('strong', {vars: {color: roleColour(rolesOf(d.node_id).find(r => roleColour(r))) ?? 'inherit'}}, d.name), h('small', null, doing(d)))))))) : null;
  return h('div', null, h('h2', null, h('a', {href: '#nodes'}, 'Nodes')), flockGroups(list, state.roles?.roles ?? []).map(([title, of]) => group(title, of)));
}
function card(d) {
  const u = useOf(d), held = d.telemetry?.local_usage?.override?.mode === 'busy', talk = state.chat?.enabled && (state.chat.people ?? []).some(p => p.node_id === d.node_id);
  return h('div', {'data-key': d.node_id}, h('div', {class: 'who'}, statusDot(d), h('div', null, h('h2', null, d.name), h('span', {class: 'soft'}, doing(d)))),
    d.connected ? h('div', {class: 'stack bars'}, useBar('CPU', u.cpu), useBar('GPU', u.gpu), useBar('Memory', u.memory)) : null,
    state.roles?.roles.length ? roleChips(d.node_id) : null,
    isHub(d) || !d.connected ? null : h('div', {class: 'between'}, h('span', {class: 'soft'}, 'Connection'), h('span', null, linkText(d))),
    h('div', {class: 'row'}, h('a', {class: 'btn main slim', href: nodeLink(d.node_id)}, 'Open'), talk ? btn('Message', 'write', {'data-id': d.node_id}, 'slim') : null,
      d.connected ? btn(held ? 'Mark as free' : 'Mark as busy', 'busy', {'data-id': d.node_id, 'data-held': held ? 'yes' : 'no'}, 'slim') : null));
}
ACT.card = el => { state.card = state.card === el.dataset.id ? null : el.dataset.id; state.cardAt = el.getBoundingClientRect().top; };
ACT.write = el => { state.talk = `pc:${el.dataset.id}`; state.card = null; location.hash = '#chat'; };
addEventListener('click', e => { if (state.card && !e.target.closest?.('#card,#flock')) { state.card = null; render(); } });
addEventListener('keydown', e => { if (e.key === 'Escape' && state.card) { const id = state.card; state.card = null; render(); document.querySelector(`#flock [data-id="${CSS.escape(id)}"]`)?.focus(); } });
function renderFlock() {
  morphChildren($('flock'), h('div', null, state.status ? flock() : null));
  const d = state.card && device(state.card), box = $('card');
  box.hidden = !d;
  if (d) { morphChildren(box, h('div', null, card(d))); box.style.top = `${Math.max(16, Math.min(state.cardAt ?? 16, innerHeight - box.offsetHeight - 16))}px`; } else box.replaceChildren();
}

function render() {
  const {page, rest} = route(), extra = [...showPages(), ...modulePages()], all = [...PAGES, ...extra], def = all.find(p => p.id === page) ?? {title: state.ui ? 'Page not found' : '…', build: () => none(state.ui ? 'This page does not exist, or its module is off.' : 'Reading…')};
  const [title, under] = def.heading?.(rest) ?? [def.title, ''], key = location.hash;
  $('title').textContent = title;
  $('under').textContent = under;
  document.title = `${title} · eef`;
  const link = p => h('a', {href: pageLink(p), 'data-key': p.id, 'aria-current': p.id === page ? 'page' : null}, h('span', null, p.title), h('span', null, String(p.count?.() ?? '')));
  morphChildren($('nav'), h('nav', null, PAGES.filter(p => p.when?.() ?? true).map(link), extra.length ? h('i', {class: 'sep', 'data-key': 'sep'}) : null, extra.map(link)));
  morphChildren($('actions'), h('div', null, MAIN ? [] : def.actions?.(rest) ?? []));
  const log = document.querySelector('.log'), atEnd = !log || log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  const view = state.status || page === 'chat' ? def.build(rest) : none('Connecting to eef…'), now = $('view').firstChild;
  if (shown !== key || !now) { $('view').replaceChildren(view); if (shown !== key) scrollTo(0, 0); shown = key; menu(false); } else morph(now, view);
  const fresh = document.querySelector('.log');
  if (fresh && atEnd) fresh.scrollTop = fresh.scrollHeight;
  renderFlock();
  morphChildren($('which'), h('div', null, h('a', {href: '/', 'aria-current': MAIN ? null : 'page'}, MAIN || state.sees ? 'Backup' : 'Network'), MAIN || state.sees ? h('a', {href: '/main/', 'aria-current': MAIN ? 'page' : null}, 'Main') : null, h('a', {href: '/this-node/'}, 'This node')));
  $('about').textContent = state.status ? `eef ${state.status.version ?? ''}` : 'connecting…';
  $('conn').hidden = !state.failures;
  // Nodes need a few seconds to come back after this coordinator restarts.
  const part = state.status ? partOf(state.status.coordinator, devices(), state.chat) : null;
  if (part !== spareSince[0]) spareSince = [part, Date.now()];
  const says = !state.failures && ['home', 'nodes', 'network', 'roles', 'invites', 'settings'].includes(page) && (part !== 'spare' || Date.now() - spareSince[1] > 15000) && SPARE[part];
  $('spare').hidden = !says;
  morphChildren($('spare'), h('div', null, says ? h('span', null, says[0]()) : null, says?.[1] ? btn(says[1], 'take-charge', {}, 'slim') : null));
  if (state.failures) $('conn').textContent = `The coordinator is not answering${state.lastOk ? `. Last answer ${ago(state.lastOk, Date.now())}` : ''}. This page reconnects by itself.`;
}
function dialog(title, ...body) { const d = $('dialog'); d.replaceChildren(h('div', {class: 'stack'}, h('h2', null, title), body)); if (!d.open) d.showModal(); }
ACT.close = () => $('dialog').close();
// An empty name brings back the one the node came with.
async function giveName(id, name) {
  const own = device(id)?.node_name;
  await post('/api/commands/node-names', name ? {node_id: id, name} : {node_id: id});
  toast(name ? `Renamed to ${name}.` : `Back to its own name${own ? `, ${own}` : ''}.`);
}
const FORMS = {
  become,
  name: async f => {
    const id = f.dataset.id, name = f.elements.name.value.trim();
    if (state.naming !== id) return;
    stopNaming();
    if (name !== nameOf(id)) await giveName(id, name);
  },
  rename: async f => { await giveName(f.dataset.id, f.elements.name.value.trim()); ACT.close(); },
  invite: async f => {
    const {label, minutes, uses, role} = f.elements, to = role?.value, note = label.value.trim(), many = Number(uses.value);
    if (to && roleOf(to)?.permissions.work === 'allow' && !goAhead('Whoever joins with this invite')) return;
    const r = await command('/api/commands/invites', {operation: 'create', minutes: Number(minutes.value), ...(many === 1 ? {} : {uses: many}), ...(to ? {role: to} : {}), ...(note ? {label: note} : {})});
    state.invites = r;
    dialog('Your invite', h('textarea', {id: 'code', readonly: true, rows: 5, 'aria-label': 'Invite', value: r.code}), h('p', null, `${many === 0 ? 'Works for any number of nodes' : many > 1 ? `Works for ${many} nodes` : 'Works once'}, until ${ends(r.created) === 'never' ? 'you revoke it' : when(r.created.expires_ms)}.`), h('p', {class: 'soft'}, 'Anyone who has it can join, so share it only with them. Keep a copy: eef cannot show it again.'), h('div', {class: 'row'}, btn('Copy as a link', 'copy-link', {}, 'main'), btn('Copy it', 'copy'), btn('Close', 'close')));
  },
  show: async f => { const field = f.elements.text, value = field.value; if (!value.trim()) return; await ask('do', {module: f.dataset.module, name: f.dataset.name, value}); field.value = ''; forget(field); },
  ask: askModel, notice: sendNotice,
  say: async f => { const field = f.elements.text, text = field.value; if (!text.trim()) return; await say('send', {conversation: f.dataset.id, text, client_id: crypto.randomUUID()}); field.value = ''; forget(field); await readChat(); },
};
async function act(work, control) {
  if (control) control.disabled = true;
  try { await work(); } catch (e) { toast(e.message, true); } finally { if (control) control.disabled = false; }
  render();
  refresh();
}
addEventListener('click', e => { const el = e.target.closest?.('[data-do]'); if (el && ACT[el.dataset.do]) act(() => ACT[el.dataset.do](el), null); });
addEventListener('change', e => { const el = e.target.closest?.('[data-on]'); if (el && ACT[el.dataset.on]) act(async () => { try { await ACT[el.dataset.on](el); } catch (x) { if (el.type !== 'number') { el.blur(); forget(el); } throw x; } }, null); });
addEventListener('submit', e => { const f = e.target; if (!f.dataset.form) return; e.preventDefault(); const b = f.querySelector('button:not([type=button])'); if (!b?.disabled) act(() => FORMS[f.dataset.form](f), b); });
addEventListener('hashchange', () => { state.route = parseRoute(location.hash); state.editing = false; state.naming = null; state.card = null; state.note = null; tip.hidden = true; $('dialog').close(); render(); refresh(); });
// Clicking elsewhere saves the name; switching to another window does not.
addEventListener('focusout', e => { if (state.naming && e.target.matches?.('.naming input') && document.hasFocus()) e.target.form?.requestSubmit(); });
addEventListener('keydown', e => {
  if (e.key === 'Escape' && e.target.matches?.('.naming input')) { e.preventDefault(); stopNaming(); }
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.target.matches?.('.say textarea')) { e.preventDefault(); e.target.form.requestSubmit(); }
  if (e.key === '/' && !e.ctrlKey && !e.altKey && !e.target.closest?.('input,textarea,select,dialog')) { e.preventDefault(); $('search').focus(); }
});

// ---- find
const findable = () => [...PAGES.filter(p => p.when?.() ?? true), ...showPages(), ...modulePages()].map(p => ({label: p.title, kind: 'page', href: pageLink(p)})).concat(devices().map(d => ({label: d.name || d.node_id, kind: 'node', href: nodeLink(d.node_id)})), [...new Set((state.status?.models ?? []).map(m => m.model_id))].map(m => ({label: m, kind: 'model', href: '#models'})), jobs().slice(0, 200).map(g => ({label: g.graph_id, kind: 'job', href: routeTo('jobs', g.graph_id)})));
let at = 0;
function results() { const list = matchItems(findable(), $('search').value); at = Math.min(at, Math.max(0, list.length - 1)); $('results').hidden = !list.length; $('results').replaceChildren(...list.map((r, i) => h('li', null, h('a', {href: r.href, class: i === at ? 'at' : null}, h('span', null, r.label), h('small', null, r.kind))))); return list; }
const endFind = () => { $('search').value = ''; $('results').hidden = true; };
$('search').addEventListener('input', () => { at = 0; results(); });
$('search').addEventListener('keydown', e => { if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); at = Math.max(0, at + (e.key === 'ArrowDown' ? 1 : -1)); results(); } if (e.key === 'Enter') { const r = results()[at]; if (r) { location.hash = r.href; endFind(); $('search').blur(); } } if (e.key === 'Escape') endFind(); });
$('results').addEventListener('click', () => setTimeout(endFind));
addEventListener('click', e => { if (!e.target.closest?.('#find')) $('results').hidden = true; });

// ---- modules' own pages: reads only, with the module's own short-lived token
const tokens = new Map();
async function moduleRead(module, path) {
  const url = new URL(String(path), location.origin);
  if (url.origin !== location.origin || !url.pathname.startsWith('/api/')) return {status: 400, body: {error: 'ask for a path under /api/'}};
  for (let again = false; ; again = true) {
    if (!(tokens.get(module)?.expires_ms - Date.now() > 60000)) tokens.set(module, await post('/api/commands/ui/module-token', {module_id: module}));
    const {token, header} = tokens.get(module), r = await fetch(url, {headers: {Accept: 'application/json', [header]: token}});
    if (r.status === 401 && !again) { tokens.delete(module); continue; }
    return {status: r.status, body: await r.json().catch(() => null)};
  }
}
addEventListener('message', async e => {
  const source = [...document.querySelectorAll('iframe[data-module]')].find(f => f.contentWindow === e.source);
  if (!source || typeof e.data !== 'object' || e.data?.path === undefined) return;
  // A sandboxed frame has no origin to name; the source is checked above.
  e.source.postMessage({id: e.data.id, ...await moduleRead(source.dataset.module, e.data.path).catch(x => ({status: 502, body: {error: x.message}}))}, '*');
});

// ---- refresh
const EVENTS = {'node.connected': (d, n) => [`${n} joined`, 'link'], 'node.disconnected': (d, n) => [`${n} left`, 'link'], 'node.local_activity': (d, n) => [d.busy ? `${n} is ${busyWord(d.reasons)}` : `${n} is free`], 'runtime.started': () => ['The coordinator started', 'link'], 'update.available': d => [`Update available: ${d.version ?? ''}`],
  'update.installed': d => [`Update installed: ${d.version ?? ''}`], 'config.saved': () => ['Settings saved'], 'node.notice_answered': (d, n) => [`${n} answered “${d.title ?? 'a notice'}”${d.choice ? `: ${d.choice}` : ''}${d.text ? ` (${d.text})` : ''}`], 'node.remote_request': (d, n) => [`${n}: ${d.summary ?? words(d.action)}, ${words(d.state)}`]};
async function readEvents() {
  if (state.eventSeq === null) state.eventSeq = Math.max(0, ((await get('/api/events?limit=1')).latest_seq ?? 0) - 200);
  const page = await get(`/api/events?after_seq=${state.eventSeq}&limit=200`);
  for (const e of page.events ?? []) { const line = EVENTS[e.topic]?.(e.data ?? {}, nameOf(e.data?.node_id)); if (line) state.feed.push([e.timestamp_ms, ...line]); }
  state.eventSeq = page.next_after ?? state.eventSeq;
  state.feed.splice(0, state.feed.length - 200);
}
let tick = 0, busy = false, again = false;
async function refresh() {
  if (busy) { again = true; return; }
  busy = true;
  const slow = tick % 5 === 0, quiet = p => p.catch(() => null);
  tick += 1;
  try {
    const [status, nodes, graphs, ui, groups, ratings, catalogue, roles, lists] = await Promise.all([get('/api/status'), get('/api/commands/nodes'), get('/api/commands/graphs'), slow || !state.ui ? quiet(get('/api/commands/ui')) : null, slow || state.route.page === 'settings' ? quiet(get('/api/commands/node-groups')) : null,
      slow ? quiet(get('/api/commands/node-ratings')) : null, state.catalogue ? null : quiet(get('/api/commands/modules/catalogue')), state.roles === false || !slow && state.route.page !== 'roles' ? null : get('/api/commands/roles').catch(() => state.roles || false), state.lists === false || !slow && !['settings', 'jobs'].includes(state.route.page) ? null : get('/api/commands/module-commands').catch(() => state.lists || false)]);
    Object.assign(state, {status, nodes, graphs: graphs.graphs ?? [], ui: ui ?? state.ui, groups: groups ?? state.groups, ratings: ratings ?? state.ratings, catalogue: catalogue?.modules ?? state.catalogue, roles: roles ?? state.roles, lists: lists ?? state.lists, failures: 0, lastOk: Date.now()});
    notePings();
    if (!MAIN && (slow && state.status.coordinator?.follows)) state.sees = (await quiet(get('/api/coordinator/follow-main')))?.standing?.see;
    if (state.route.page === 'settings') await quiet(readSettings());
    if (state.route.page === 'log' && state.log !== false) await readLog().catch(() => { state.log ??= false; });
    if (state.route.page === 'invites') state.invites = await get('/api/commands/invites').catch(e => ({error: e.message}));
    await Promise.all([quiet(readEvents()), !MAIN && (slow || state.route.page === 'chat') ? quiet(readChat()) : null, slow || showing() ? ask('list').then(r => { state.shows = r.pages ?? []; }, () => { state.shows = []; }) : null]);
    follow();
  } catch { state.failures += 1; }
  busy = false;
  render();
  if (again) { again = false; refresh(); }
}
let timer = 0;
async function loop() { clearTimeout(timer); if (document.visibilityState === 'visible') await refresh(); clearTimeout(timer); timer = setTimeout(loop, REFRESH_MS); }
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') loop(); });

theme();
// The logo as the tray and the other dashboard draw it: the beak, the bars,
// then the eyes. paint(t) draws it up to t, 0 to 1.
const smooth = x => x * x * (3 - 2 * x), clamp01 = x => Math.max(0, Math.min(1, x));
function logo() {
  const mark = svg('svg', {viewBox: '0 80 256 90', class: 'logo', 'aria-hidden': 'true'});
  const parts = [[LOGO.beak, 0, 0.28], [LOGO.bars, 0.28, 0.32], [LOGO.eyes, 0.6, 0.4]].map(([ds, start, span]) => [ds.map(d => svg('path', {d, pathLength: 1, 'stroke-dasharray': '1 2'})), start, span]);
  mark.append(...parts.flatMap(p => p[0]));
  const paint = t => { for (const [paths, start, span] of parts) for (const path of paths) { const f = smooth(clamp01((t - start) / span)); path.setAttribute('stroke-dashoffset', String(1 - f)); path.style.visibility = f > 0 ? '' : 'hidden'; } };
  return {mark, paint};
}
// Opening the page plays it large, moves it to its place and fades the page
// in. So does every reload; moving between pages does not. Times in ms.
const INTRO = {build: 1000, pause: 250, move: 400, fade: 450}, INTRO_KEY = 'eef.workbench-intro';
const easeInOut = x => x < 0.5 ? 4 * x * x * x : 1 - (-2 * x + 2) ** 3 / 2;
function intro(small) {
  let played = false;
  try { played = Boolean(sessionStorage.getItem(INTRO_KEY)) && performance.getEntriesByType('navigation')[0]?.type !== 'reload'; sessionStorage.setItem(INTRO_KEY, '1'); } catch { /* no storage: play */ }
  if (played || matchMedia('(prefers-reduced-motion: reduce)').matches) { small.paint(1); return; }
  const big = logo(), layer = $('intro'), shell = $('shell');
  layer.append(big.mark);
  layer.hidden = false;
  small.paint(1);
  small.mark.style.visibility = 'hidden';
  shell.style.setProperty('--fade', '0');
  big.paint(0);
  let began = null;
  const step = now => {
    began ??= now;
    const elapsed = now - began, fadeStart = INTRO.build + INTRO.pause + INTRO.move - 50;
    big.paint(clamp01(elapsed / INTRO.build));
    const moved = easeInOut(clamp01((elapsed - INTRO.build - INTRO.pause) / INTRO.move));
    big.mark.style.transform = 'none';
    const from = big.mark.getBoundingClientRect(), to = small.mark.getBoundingClientRect();
    big.mark.style.transform = `translate(${(to.left - from.left) * moved}px,${(to.top - from.top) * moved}px) scale(${1 + (to.width / from.width - 1) * moved})`;
    shell.style.setProperty('--fade', String(smooth(clamp01((elapsed - fadeStart) / INTRO.fade))));
    if (elapsed < fadeStart + INTRO.fade) { requestAnimationFrame(step); return; }
    small.mark.style.visibility = '';
    layer.replaceChildren();
    layer.hidden = true;
    shell.style.removeProperty('--fade');
  };
  requestAnimationFrame(step);
}
// F5 and Ctrl+R: read every file of this page again past the browser's cache.
async function fullReload() {
  try { sessionStorage.removeItem(INTRO_KEY); } catch { /* it plays anyway */ }
  await Promise.allSettled(['app.js', 'lib.js', 'app.css', './'].map(file => fetch(new URL(file, import.meta.url), {cache: 'reload'})));
  location.reload();
}
addEventListener('keydown', e => { if (e.key === 'F5' || (e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'r') { e.preventDefault(); fullReload(); } });
document.querySelector('link[rel=icon]').href = new URL('icon.svg', import.meta.url).href;
const brandLogo = logo();
$('brand').append(brandLogo.mark);
intro(brandLogo);
render();
loop();
