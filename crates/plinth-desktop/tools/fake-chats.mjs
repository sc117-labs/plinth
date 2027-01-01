// The saved conversations without Rust: the `chats_*` commands as README.md ("Saved conversations") describes them, kept in
// memory. The node tests and the browser proof use the same one, so both check the page against one set of rules.
//
// Replies are written by the test: `chats_send` only opens one, and `delta()`, `end()` and `endUnsaved()` play the backend.
// The class uses nothing from outside itself, because the proof hands its source to the browser.
export class FakeChats {
  static TEMPORARY = 2 ** 40;

  constructor({ emit = () => {}, now = () => Date.now(), instance = () => null } = {}) {
    Object.assign(this, { emit, now, instance, undoMs: 10_000, prefill: true });
    this.reset();
  }
  /** Empty again. The ids of conversations go on: the page may still know the old ones. */
  reset() {
    this.conversations = new Map();
    this.files = new Map();
    this.running = new Map(); // conversation -> { request, reply, at, compacting }
    this.deletions = new Map();
    this.next = { conversation: this.next?.conversation ?? 1, temporary: this.next?.temporary ?? FakeChats.TEMPORARY, message: 1, request: 1, deletion: 1 };
    this.status = { state: 'ready', read_only: false, preserved: null, interrupted: 0, upgraded: false };
    this.calls = [];
    /** Set by a test: the next call of a command waits for a promise, or fails with a code. */
    this.hold = {};
    this.fail = {};
    /** The saved cloud service as `byok_get` tells it, or null; `serviceError` is what that answers instead (Linux: `byok_unavailable`). */
    this.service = null;
    this.serviceError = null;
    this.serviceModels = [];
    /** What `chats_assistants` has. */
    this.library = { default: 'plain', assistants: [{ id: 'plain', name: '', system_prompt: '', params: {}, cover: 'dawn' }], snippets: [] };
    this.damaged = null;
    this.covers = new Map();
    /** The saved web search settings, with keys in memory only: `chats_tools_get` never returns a key. */
    this.search = null;
    this.searchKeys = {};
    /** The optional Pi component (off until an explicit install) and the folder `pick_folder` answers. */
    this.piInstalled = false;
    this.piSupported = true;
    /** The PC-local new-conversation default for Pi full access (off by default; tests set it). */
    this.piFullDefault = false;
    this.pickedFolder = null;
    this.piTask = null;
    this.undoResult = null;
  }
  static PROVIDERS = ['auto', 'anysearch', 'tinyfish', 'brave', 'bocha', 'tavily', 'exa', 'serper', 'zhipu'];
  static API_PROVIDERS = ['brave', 'bocha', 'tinyfish', 'anysearch', 'tavily', 'exa', 'serper', 'zhipu'];
  static HOSTS = {
    auto: 'www.bing.com', brave: 'api.search.brave.com', bocha: 'api.bocha.cn', tinyfish: 'api.search.tinyfish.ai',
    anysearch: 'api.anysearch.com', tavily: 'api.tavily.com', exa: 'api.exa.ai', serper: 'google.serper.dev', zhipu: 'open.bigmodel.cn',
  };
  static KEY_URLS = {
    brave: 'https://api-dashboard.search.brave.com/app/keys', bocha: 'https://open.bochaai.com/api-keys',
    tinyfish: 'https://agent.tinyfish.ai/api-keys', anysearch: 'https://www.anysearch.com/console/api-keys',
    tavily: 'https://app.tavily.com/home', exa: 'https://dashboard.exa.ai/api-keys',
    serper: 'https://serper.dev/dashboard', zhipu: 'https://bigmodel.cn/apikey/platform',
  };
  static AUTO_CONSENT_HOST = 'www.bing.com, lite.duckduckgo.com, api.anysearch.com';
  static needsKey(provider) { return provider !== 'auto' && provider !== 'anysearch'; }
  searchState() {
    const active = this.search?.provider || 'auto';
    const keys = {};
    for (const provider of FakeChats.API_PROVIDERS) {
      keys[provider] = !!(this.searchKeys?.[provider] || (active === provider && this.search?.key));
    }
    const activeKey = active === 'auto' ? '' : (this.search?.key ?? this.searchKeys?.[active] ?? '');
    const hasKey = active !== 'auto' && !!activeKey;
    return {
      configured: active !== 'auto',
      provider: active,
      host: FakeChats.HOSTS[active],
      consent_host: active === 'auto' ? FakeChats.AUTO_CONSENT_HOST : FakeChats.HOSTS[active],
      has_key: hasKey,
      keys,
      providers: FakeChats.PROVIDERS.map((id) => ({
        id, host: FakeChats.HOSTS[id], needs_key: FakeChats.needsKey(id), has_key: !!keys[id], key_url: FakeChats.KEY_URLS[id] || null,
      })),
    };
  }
  /** The whole in-memory backend as plain JSON, for a page reload in a proof (`restore` puts it back). */
  snapshot() {
    return structuredClone({
      conversations: [...this.conversations.values()].map((c) => ({ ...c, messages: [...c.messages.values()] })),
      running: [...this.running.entries()],
      search: this.search,
      searchKeys: this.searchKeys,
      service: this.service,
      serviceModels: this.serviceModels,
      next: this.next,
      status: this.status,
      library: this.library,
      files: [...this.files.entries()],
      piInstalled: this.piInstalled,
    });
  }
  restore(snap) {
    const s = structuredClone(snap);
    this.conversations = new Map(s.conversations.map((c) => {
      const { messages, ...rest } = c;
      return [c.id, { ...rest, messages: new Map(messages.map((m) => [m.id, { tools: [], ...m }])) }];
    }));
    this.running = new Map(s.running);
    this.search = s.search ?? null;
    this.searchKeys = s.searchKeys ?? {};
    this.service = s.service ?? null;
    this.serviceModels = s.serviceModels || [];
    this.next = s.next;
    this.status = s.status;
    this.library = s.library;
    this.files = new Map(s.files || []);
    this.piInstalled = !!s.piInstalled;
  }

  /* ---------- helpers ---------- */
  error(code, params = {}) { return JSON.stringify({ code, params }); }
  need(id) {
    const c = this.conversations.get(id);
    if (!c || c.deleted) throw this.error('chat_not_found');
    return c;
  }
  open() { if (this.status.state !== 'ready') throw this.error(this.status.error.code, this.status.error.params); }
  writable(id) { if (id < FakeChats.TEMPORARY) { this.open(); if (this.status.read_only) throw this.error('chat_store_newer'); } }
  meta(c) {
    const { id, title, pinned, created_at, updated_at, version, current_leaf, target, imported_target } = c;
    return structuredClone({ id, title, pinned, created_at, updated_at, version, current_leaf, target, imported_target, settings: c.settings || {}, temporary: id >= FakeChats.TEMPORARY });
  }
  /** A row of the list: without the settings, for a system prompt can be long. */
  row(c) { const m = this.meta(c); delete m.settings; return m; }
  localTarget() {
    const i = this.instance();
    if (i?.state !== 'running') throw this.error('chat_no_model');
    return { kind: 'local', model: i.library_id || `${i.repo}/${i.file}`, instance_alias: i.alias };
  }
  /** What the host makes of the `target` of a request. */
  picked(target) {
    if (target.kind === 'local') return this.localTarget();
    const s = this.savedService();
    if (s.keyRef !== target.key_ref) throw this.error('chat_service_changed');
    return { kind: 'service', service_id: s.keyRef, model: target.model || s.model, instance_alias: null, host: new URL(s.baseUrl).host };
  }
  savedService() {
    if (this.serviceError) throw this.error(this.serviceError === 'byok_unavailable' ? 'chat_service_unsupported' : 'chat_service_unreadable');
    if (!this.service) throw this.error('chat_service_missing');
    return this.service;
  }
  live(c) { return [...c.messages.values()].filter((m) => !m.deletion); }
  children(c, parent) { return this.live(c).filter((m) => m.parent === parent).sort((a, b) => a.id - b.id); }
  selected(c, parent) { return parent == null ? c.first : c.messages.get(parent).selected_child; }
  select(c, parent, id) { if (parent == null) c.first = id; else c.messages.get(parent).selected_child = id; }
  path(c, leaf) {
    const out = [];
    for (let id = leaf; id != null; id = c.messages.get(id).parent) out.unshift(c.messages.get(id));
    return out;
  }
  descend(c, id) {
    for (;;) {
      const next = c.messages.get(id).selected_child;
      if (next == null || c.messages.get(next)?.deletion) return id;
      id = next;
    }
  }
  setLeaf(c, leaf) {
    for (const m of leaf == null ? [] : this.path(c, leaf)) this.select(c, m.parent, m.id);
    c.current_leaf = leaf;
  }
  summaryFor(c, leaf) {
    const on = new Set(leaf == null ? [] : this.path(c, leaf).map((m) => m.id));
    return c.summaries.filter((s) => on.has(s.covers_to) && s.covers_to !== leaf).at(-1) || null;
  }
  get(id) {
    const c = this.need(id);
    const run = this.running.get(id);
    const messages = (c.current_leaf == null ? [] : this.path(c, c.current_leaf)).map(({ deletion, ...m }) => ({ ...m, siblings: this.children(c, m.parent).map((s) => s.id) }));
    return structuredClone({
      conversation: this.meta(c), messages, summary: this.summaryFor(c, c.current_leaf),
      running: run && !run.compacting ? { request: run.request, reply: run.reply } : null, compacting: run?.compacting ? run.request : null,
      tools: structuredClone(c.tools || { search: false, mcp: [] }), grants: structuredClone(c.grants || []),
      pi: { context_files: structuredClone(c.piContextFiles || []), evicted: structuredClone(c.piEvicted || []) },
    });
  }
  add(c, parent, role, content, more = {}) {
    const at = this.now();
    const m = { id: this.next.message++, parent, selected_child: null, role, status: 'done', content, thinking: '', model: null, target: c.target, usage: null, finish_reason: null, created_at: at, updated_at: at, files: [], deletion: null, tools: [], ...more };
    c.messages.set(m.id, m);
    this.setLeaf(c, m.id);
    return m;
  }
  /** A finished conversation, for a test to begin with: `turns` are [question, answer] pairs. */
  seed({ title = '', turns = [], target = null, updated_at = this.now(), pinned = false, temporary = false, imported_target = null, settings = {}, tools = null } = {}) {
    const id = temporary ? this.next.temporary++ : this.next.conversation++;
    const c = { id, title, pinned, created_at: updated_at, updated_at, version: 1, current_leaf: null, first: null, target, imported_target, settings, messages: new Map(), summaries: [], deleted: false, tools: structuredClone(tools || { search: false, mcp: [] }), grants: [], piContextFiles: [], piEvicted: [] };
    this.conversations.set(id, c);
    for (const [q, a, more] of turns) {
      this.add(c, c.current_leaf, 'user', q);
      this.add(c, c.current_leaf, 'assistant', a, more);
    }
    return c;
  }
  begin(c, parent, compacting = false) {
    const run = this.running.get(c.id);
    if (run) throw this.error(run.compacting ? 'chat_compacting' : 'chat_busy');
    const request = `turn-${this.next.request++}`;
    this.running.set(c.id, { request, reply: null, at: { thinking: 0, delta: 0 }, compacting });
    return request;
  }
  turn(req, op) {
    this.writable(req.id);
    const c = this.need(req.id);
    if (this.running.has(c.id)) throw this.error(this.running.get(c.id).compacting ? 'chat_compacting' : 'chat_busy');
    if (c.version !== req.version) throw this.error('chat_changed', { current: c.version });
    if (!c.target) throw this.error('chat_no_target');
    if (c.target.kind === 'local') {
      const i = this.instance();
      if (i?.state !== 'running' || JSON.stringify(this.localTarget()) !== JSON.stringify(c.target)) throw this.error('chat_model_changed', { model: c.target.model });
    }
    if (c.target.kind === 'service' && this.savedService().keyRef !== c.target.service_id) throw this.error('chat_service_changed');
    let user = null, parent = req.parent ?? null;
    if (op === 'regenerate' && !(c.messages.get(parent)?.role === 'user' && c.messages.get(parent).status !== 'refused')) throw this.error('chat_not_accepted', { detail: 'not accepted: only a user message that was not refused can be answered again' });
    if (op === 'continue' && !c.messages.get(parent)?.content.trim()) throw this.error('chat_nothing_to_continue');
    // an engine that cannot take up its own last word is asked with a message
    if (op !== 'regenerate' && !(op === 'continue' && this.prefill)) {
      const files = (req.files || []).map((f) => {
        if (f.hash) return { ...c.messages.get(f.message).files.find((x) => x.hash === f.hash) };
        const hash = `h${this.files.size + 1}`.padEnd(64, '0');
        this.files.set(hash, f.data);
        return { hash, name: f.name, mime: f.mime, size: Math.floor(f.data.length * 3 / 4) };
      });
      user = this.add(c, parent, 'user', req.content, { files }).id;
      parent = user;
    }
    const request = this.begin(c, parent);
    const reply = this.add(c, parent, 'assistant', '', { status: 'generating' }).id;
    this.running.get(c.id).reply = reply;
    c.version++;
    c.updated_at = this.now();
    return { request, conversation: c.id, version: c.version, user, reply };
  }

  /* ---------- what the backend does by itself ---------- */
  /** The next words of the reply that is being written. `tell: false` writes them without an event (it got lost, or comes later). */
  delta(id, delta, { thinking = '', tell = true, ...more } = {}) {
    const run = this.running.get(id), m = this.conversations.get(id).messages.get(run.reply);
    const event = { id: run.request, conversation: id, reply: run.reply, done: false, delta, thinking, at: { ...run.at }, elapsed_ms: 100, ...more };
    m.content += delta; m.thinking += thinking;
    run.at.delta += delta.length; run.at.thinking += thinking.length;
    if (tell) this.emit('chat://delta', event);
    return event;
  }
  finish(id, status, more) {
    const run = this.running.get(id), c = this.conversations.get(id), m = c.messages.get(run.reply);
    // what is saved with the reply is what its last event tells
    const usage = { ttft_ms: 100.5, total_tokens: 120, completion_tokens: null, prefill_tps: null, decode_tps: null, tokens: 20, tok_s: 50, elapsed_ms: 900, reading_requests: null, reading_ms: null };
    for (const key of Object.keys(usage)) if (key in more) usage[key] = more[key];
    const event = { id: run.request, conversation: id, reply: run.reply, done: true, delta: '', status, finish_reason: status === 'done' ? 'stop' : null, sent: true, ...usage, ...(status === 'stopped' ? { cancelled: true } : {}), ...more };
    Object.assign(m, { status, finish_reason: event.finish_reason, usage, model: this.instance()?.name || null });
    if (status === 'refused' && this.children(c, m.parent).length === 1) c.messages.get(m.parent).status = 'refused';
    c.updated_at = this.now();
    return { event, c };
  }
  end(id, status = 'done', more = {}) {
    const { event, c } = this.finish(id, status, more);
    this.running.delete(id);
    event.version = ++c.version;
    if (more.tell !== false) this.emit('chat://delta', event);
    return event;
  }
  /** The reply ended but the disk refused it, so nothing of that is in what `chats_get` answers; `saved()` is the try that works. */
  endUnsaved(id, { code = 'chat_store_disk_full', status = 'done', ...more } = {}) {
    const before = structuredClone([...this.conversations.get(id).messages.values()]);
    const { event, c } = this.finish(id, status, more);
    this.running.get(id).ended = [status, more];
    for (const m of before) c.messages.set(m.id, m);
    this.emit('chat://delta', { ...event, save_error: { code, params: {} } });
  }
  saved(id) {
    const { reply, ended } = this.running.get(id), c = this.conversations.get(id);
    this.finish(id, ...ended);
    this.running.delete(id);
    this.emit('chats://saved', { conversation: id, reply, version: ++c.version });
  }
  compactStep(id, pass, part, parts) { this.emit('chats://compact', { id: this.running.get(id).request, conversation: id, done: false, pass, part, parts }); }
  compactEnd(id, { content = 'Notes.', error = null, cancelled = false } = {}) {
    const { request, end } = this.running.get(id), c = this.conversations.get(id);
    this.running.delete(id);
    const event = { id: request, conversation: id, done: true, sent: true };
    if (cancelled) event.cancelled = true;
    else if (error) event.error = error;
    else { c.summaries.push({ covers_to: end, content, model: 'm', created_at: this.now() }); event.version = ++c.version; }
    this.emit('chats://compact', event);
  }

  /* ---------- the commands ---------- */
  handles(cmd) { return cmd.startsWith('chats_') || cmd === 'chat_cancel' || cmd.startsWith('byok_') || cmd.startsWith('pi_component_') || cmd === 'download_cancel' || cmd === 'pick_folder'; }
  piStatus() {
    const installed = this.piInstalled, supported = this.piSupported;
    const dir = 'C:\\Plinth\\components\\pi\\1.12.0\\windows-x64';
    return {
      installed, supported, state: installed ? 'installed' : supported ? 'not_installed' : 'unsupported', pinned_version: '1.12.0',
      version: installed ? '1.12.0' : null, exe: installed ? `${dir}\\pi.exe` : null, dir,
      component_dir: 'C:\\Plinth\\components\\pi', platform: supported ? 'windows-x64' : null, license: null,
      download_bytes: 62_104_500,
      asset: { name: 'pi-windows-x64.zip', url: 'https://github.com/earendil-works/pi/releases/download/v1.12.0/pi-windows-x64.zip', size: 62_104_500, sha256: 'e5a6085dabaeb534bf3893efab2976c56513dc14b61434e8e70c62af624950ee' },
    };
  }
  pi_component_status() { return this.piStatus(); }
  pi_component_install() { const id = `pi-${this.next.request++}`; this.piTask = id; return { task_id: id }; }
  pi_component_uninstall() { const removed = this.piInstalled; this.piInstalled = false; this.piTask = null; return { removed, status: this.piStatus() }; }
  download_cancel({ task_id } = {}) { return { task_id, cancelled: true }; }
  pick_folder() { return this.pickedFolder; }
  byok_get() { if (this.serviceError) throw this.serviceError; return this.service && { ...this.service }; }
  byok_save({ baseUrl, model }) { this.service = { baseUrl, model, keyRef: `ref-${this.next.request++}` }; return { ...this.service }; }
  byok_delete() { this.service = null; }
  chats_models({ key_ref }) { if (this.savedService().keyRef !== key_ref) throw this.error('chat_service_changed'); return { data: this.serviceModels.map((id) => ({ id })) }; }
  async handle(cmd, req = {}) {
    this.calls.push([cmd, structuredClone(req)]);
    if (this.hold[cmd]) { const wait = this.hold[cmd]; delete this.hold[cmd]; await wait; }
    if (this.fail[cmd]) { const e = this.fail[cmd]; delete this.fail[cmd]; throw this.error(e.code || e, e.params); }
    return this[cmd](req);
  }
  chats_status({ retry }) { if (retry && this.afterRetry) this.status = this.afterRetry; return structuredClone(this.status); }
  chats_create({ title = '', target = null, temporary = false, settings = {}, tools = null }) {
    if (!temporary) this.writable(0);
    if (temporary && settings?.mode === 'pi') throw this.error('pi_temporary_unsupported');
    const next = structuredClone(settings);
    // New Pi conversations take this PC's default permission only when the page did not choose one explicitly.
    if (next?.mode === 'pi' && !Object.hasOwn(next, 'pi_permission') && this.piFullDefault) next.pi_permission = 'full';
    return this.meta(this.seed({ title, target: target ? this.picked(target) : null, temporary, settings: next, tools: this.checkedTools(tools) }));
  }
  checkedTools(tools) {
    const out = { search: !!tools?.search, mcp: Array.isArray(tools?.mcp) ? [...tools.mcp] : [] };
    if (out.mcp.some((id) => !this.mcpIds().includes(id))) throw this.error('chat_not_accepted', { detail: 'not accepted: unknown MCP server' });
    return out;
  }
  mcpIds() { return []; }
  chats_tools_get() { return { search: this.searchState(), mcp: [] }; }
  chats_tools_save_search({ provider, key, clear } = {}) {
    if (clear) {
      if (key != null) throw this.error('chat_not_accepted', { detail: 'clear cannot be combined with key' });
      const oldActive = this.search?.provider || 'auto';
      if (provider != null) {
        if (!FakeChats.PROVIDERS.includes(provider)) throw this.error('chat_not_accepted', { detail: 'provider must be auto, brave, bocha, tinyfish, anysearch, tavily, exa, serper or zhipu' });
        if (provider === 'auto') throw this.error('chat_not_accepted', { detail: 'auto has no key to remove' });
        if (oldActive === provider && this.search?.key) this.searchKeys[provider] = this.search.key;
        delete this.searchKeys[provider];
        if (oldActive === provider) {
          this.search = null;
          for (const c of this.conversations.values()) c.grants = (c.grants || []).filter((g) => g.server !== 'search');
        }
        return { search: this.searchState() };
      }
      const had = !!this.search || Object.keys(this.searchKeys || {}).length > 0;
      this.search = null;
      this.searchKeys = {};
      if (had) for (const c of this.conversations.values()) c.grants = (c.grants || []).filter((g) => g.server !== 'search');
      return { search: this.searchState() };
    }
    if (!provider || !FakeChats.PROVIDERS.includes(provider)) throw this.error('chat_not_accepted', { detail: 'provider must be auto, brave, bocha, tinyfish, anysearch, tavily, exa, serper or zhipu' });
    const oldActive = this.search?.provider || 'auto';
    if (oldActive !== 'auto' && oldActive !== provider && this.search?.key) this.searchKeys[oldActive] = this.search.key;
    if (provider === 'auto') {
      if (key != null && key !== '') throw this.error('chat_not_accepted', { detail: 'auto search uses no key' });
      this.search = null;
    } else if (provider === 'anysearch') {
      let k = key;
      if (k === '') {
        delete this.searchKeys.anysearch;
      } else if (k == null) {
        k = this.searchKeys.anysearch || '';
      } else if (typeof k === 'string' && /^[\x21-\x7e]{1,4096}$/.test(k)) {
        this.searchKeys.anysearch = k;
      } else {
        throw this.error('chat_search_key');
      }
      this.search = { provider, key: k || '' };
    } else {
      let k = key;
      if (k == null) {
        k = this.searchKeys[provider];
        if (!k) throw this.error('chat_search_key');
      } else if (typeof k !== 'string' || !k || !/^[\x21-\x7e]{1,4096}$/.test(k)) {
        throw this.error('chat_search_key');
      } else {
        this.searchKeys[provider] = k;
      }
      this.search = { provider, key: k };
    }
    const changed = oldActive !== provider;
    if (changed) for (const c of this.conversations.values()) c.grants = (c.grants || []).filter((g) => g.server !== 'search');
    return { search: this.searchState() };
  }
  chats_set_tools({ id, tools }) {
    this.writable(id);
    const c = this.need(id);
    const next = this.checkedTools(tools);
    c.tools = next;
    return { version: ++c.version, tools: structuredClone(next) };
  }
  toolCall(id, seq) {
    const c = this.need(id), run = this.running.get(id);
    if (!run) throw this.error('chat_tool_gone');
    const m = c.messages.get(run.reply);
    const call = (m?.tools || []).find((x) => x.seq === seq);
    if (!call) throw this.error('chat_tool_gone');
    return { c, run, m, call };
  }
  /** A tool call the model made: written on the running reply and told with `chat://tool`. */
  addTool(id, call = {}) {
    const c = this.need(id), run = this.running.get(id);
    if (!run) throw this.error('chat_tool_busy');
    const m = c.messages.get(run.reply);
    const seq = call.seq ?? (m.tools?.length || 0);
    const granted = (c.grants || []).some((g) => g.server === (call.server || 'search') && g.tool === (call.tool || 'web_search'));
    const full = { seq, round: 0, at: m.content.length, call_id: `call_${seq}`, server: 'search', tool: 'web_search', function_name: 'web_search', arguments: '{"query":"test"}', status: granted ? 'running' : 'awaiting', result: null, is_error: false, ms: null, ...call };
    m.tools ||= [];
    const at = m.tools.findIndex((x) => x.seq === seq);
    if (at >= 0) m.tools[at] = full; else m.tools.push(full);
    m.tools.sort((a, b) => a.seq - b.seq);
    this.emit('chat://tool', { id: run.request, conversation: id, reply: run.reply, call: structuredClone(full) });
    return full;
  }
  /** Moves a call to another state (running/done/failed/stopped) and tells the page. */
  stepTool(id, seq, patch = {}) {
    const { run, m, call } = this.toolCall(id, seq);
    Object.assign(call, patch);
    this.emit('chat://tool', { id: run.request, conversation: id, reply: run.reply, call: structuredClone(call) });
    return call;
  }
  chats_tool_decide({ id, request, seq, allow, remember = false }) {
    const c = this.need(id), run = this.running.get(id);
    if (!run || run.request !== request) throw this.error('chat_tool_gone');
    const m = c.messages.get(run.reply);
    const call = (m?.tools || []).find((x) => x.seq === seq && x.status === 'awaiting');
    if (!call) throw this.error('chat_tool_gone');
    if (!allow) {
      call.status = 'denied'; call.result = '用户不允许执行这次工具调用。'; call.is_error = true;
      this.emit('chat://tool', { id: request, conversation: id, reply: run.reply, call: structuredClone(call) });
      return {};
    }
    if (remember) {
      c.grants ||= [];
      if (call.can_remember !== false && !c.grants.some((g) => g.server === call.server && g.tool === call.tool)) c.grants.push({ server: call.server, tool: call.tool });
    }
    call.status = 'running';
    this.emit('chat://tool', { id: request, conversation: id, reply: run.reply, call: structuredClone(call) });
    return {};
  }
  chats_tool_forget({ id, server, tool }) {
    this.writable(id);
    const c = this.need(id);
    if ((server == null) !== (tool == null)) throw this.error('chat_not_accepted', { detail: 'server and tool go together' });
    c.grants = server == null ? [] : (c.grants || []).filter((g) => !(g.server === server && g.tool === tool));
    return {};
  }
  chats_undo_pi_changes({ id, reply }) {
    this.writable(id);
    const c = this.need(id), m = c.messages.get(reply);
    if (this.running.has(id)) return { ok: false, reason: 'busy', files: [], conflicts: [], unavailable: [], failed: [], restored: [], deleted: [] };
    if (!m?.undo || !Array.isArray(m.undo.files) || !m.undo.files.length) {
      return { ok: false, reason: 'nothing', files: [], conflicts: [], unavailable: [], failed: [], restored: [], deleted: [] };
    }
    if (m.undo.state === 'undone') return { ok: false, reason: 'already_undone', files: m.undo.files.map((f) => f.path), conflicts: [], unavailable: [], failed: [], restored: [], deleted: [] };
    const res = this.undoResult ? structuredClone(this.undoResult) : {
      ok: true, reason: 'ok', files: m.undo.files.map((f) => f.path),
      restored: m.undo.files.filter((f) => f.status !== 'new').map((f) => f.path),
      deleted: m.undo.files.filter((f) => f.status === 'new').map((f) => f.path),
      conflicts: [], unavailable: [], failed: [],
    };
    if (res.ok) {
      m.undo.state = 'undone'; m.undo.available = false; m.undo.conflicts = [];
      for (const call of m.tools || []) { call.undo_state = 'undone'; if (call.change_state) call.change_state = 'undone'; }
    } else if (res.reason === 'conflict') {
      m.undo.state = 'conflict'; m.undo.available = false; m.undo.conflicts = [...(res.conflicts || [])];
      for (const call of m.tools || []) call.undo_state = 'conflict';
    } else if (res.reason === 'unavailable') {
      m.undo.state = 'evicted'; m.undo.available = false; m.undo.evicted = [...(res.unavailable || [])];
      for (const call of m.tools || []) { call.undo_state = 'evicted'; if (call.change_state) call.change_state = 'evicted'; }
    }
    return res;
  }
  ordered() {
    return [...this.conversations.values()].filter((c) => !c.deleted && c.id < FakeChats.TEMPORARY)
      .sort((a, b) => b.pinned - a.pinned || b.updated_at - a.updated_at || b.id - a.id);
  }
  page(rows, after, limit, of = (x) => x) {
    const past = (c) => !after || c.pinned < after.pinned || (c.pinned === after.pinned && (c.updated_at < after.updated_at || (c.updated_at === after.updated_at && c.id < after.id)));
    const items = rows.filter((r) => past(of(r))).slice(0, limit), last = items.at(-1) && of(items.at(-1));
    return { items, next: items.length === limit ? { pinned: last.pinned, updated_at: last.updated_at, id: last.id } : null };
  }
  chats_list({ after = null, limit = 50 }) {
    this.open();
    const { items, next } = this.page(this.ordered(), after, limit);
    return { items: items.map((c) => this.row(c)), next };
  }
  chats_search({ query, after = null, limit = 50 }) {
    this.open();
    const words = query.trim().toLowerCase();
    const hits = !words ? [] : this.ordered().flatMap((c) => {
      const m = this.live(c).filter((x) => x.content.toLowerCase().includes(words)).at(-1);
      const text = m ? m.content : c.title.toLowerCase().includes(words) ? c.title : null;
      if (text == null) return [];
      const at = text.toLowerCase().indexOf(words);
      return [{ conversation: c, message: m?.id ?? null, excerpt: text.slice(Math.max(0, at - 40), at + words.length + 40).split(/\s+/).join(' ').trim() }];
    });
    const { items, next } = this.page(hits, after, limit, (h) => h.conversation);
    return { items: items.map((h) => ({ ...h, conversation: this.row(h.conversation) })), next };
  }
  chats_get({ id }) { if (id < FakeChats.TEMPORARY) this.open(); return this.get(id); }
  /** What an Office file says: `office`, which a test sets. */
  chats_read_office() { return this.office; }
  chats_stop_reading() { return null; }
  chats_file({ hash }) { return Uint8Array.from(atob(this.files.get(hash)), (c) => c.charCodeAt(0)).buffer; }
  change(id, set) { this.writable(id); const c = this.need(id); Object.assign(c, set); return { version: ++c.version }; }
  chats_rename({ id, title }) { return this.change(id, { title: title.split(/\s+/).join(' ').trim() }); }
  chats_pin({ id, pinned }) { return this.change(id, { pinned }); }
  chats_set_target({ id, target: asked }) { const target = this.picked(asked); const c = this.need(id); c.grants = []; return { ...this.change(id, { target }), target }; }
  chats_set_settings({ id, settings }) {
    const c = this.need(id), current = c.settings || {}, next = structuredClone(settings);
    if (id >= FakeChats.TEMPORARY && next.mode === 'pi') throw this.error('pi_temporary_unsupported');
    // As the real command: an assistant template (or an older page) omits mode/workspace, so the saved values stay.
    if (!Object.hasOwn(settings, 'mode') && Object.hasOwn(current, 'mode')) next.mode = structuredClone(current.mode);
    if (!Object.hasOwn(settings, 'workspace') && Object.hasOwn(current, 'workspace')) next.workspace = structuredClone(current.workspace);
    if (!Object.hasOwn(settings, 'pi_tools') && Object.hasOwn(current, 'pi_tools')) next.pi_tools = structuredClone(current.pi_tools);
    if (!Object.hasOwn(settings, 'pi_permission') && Object.hasOwn(current, 'pi_permission')) next.pi_permission = structuredClone(current.pi_permission);
    return this.change(id, { settings: next });
  }
  chats_assistants() { return { ...structuredClone(this.library), damaged: this.damaged }; }
  chats_save_assistants(all) {
    const next = structuredClone(all);
    for (const a of next.assistants) if (a.cover?.data) { const image = `${this.covers.size + 1}`.padEnd(64, '0') + '.webp'; this.covers.set(image, a.cover.data); a.cover = { image }; }
    if (!next.assistants.some((a) => a.id === 'plain')) next.assistants.unshift(this.library.assistants.find((a) => a.id === 'plain'));
    if (!next.assistants.some((a) => a.id === next.default)) next.default = 'plain';
    return structuredClone(this.library = next);
  }
  chats_cover({ image }) { return Uint8Array.from(atob(this.covers.get(image)), (c) => c.charCodeAt(0)).buffer; }
  chats_delete({ id }) {
    this.writable(id);
    const run = this.running.get(id);
    this.need(id).deleted = true;
    if (run) { if (run.compacting) this.compactEnd(id, { error: { code: 'chat_compact_changed', params: {} } }); else this.end(id, 'stopped'); }
    return { undo_ms: this.undoMs };
  }
  chats_undo_delete({ id }) {
    const c = this.conversations.get(id);
    if (!c?.deleted) throw this.error('chat_not_found');
    c.deleted = false;
    return this.meta(c);
  }
  chats_delete_message({ id, message }) {
    this.writable(id);
    const c = this.need(id), top = c.messages.get(message);
    if (!top || top.deletion) throw this.error('chat_not_found');
    const deletion = this.next.deletion++, old = { leaf: c.current_leaf, selected: this.selected(c, top.parent) };
    let messages = 0;
    const hide = (m) => { m.deletion = deletion; messages++; this.live(c).filter((x) => x.parent === m.id).forEach(hide); };
    hide(top);
    const beside = this.children(c, top.parent);
    if (old.selected === message) this.select(c, top.parent, (beside.filter((m) => m.id < message).at(-1) || beside[0])?.id ?? null);
    if (c.messages.get(c.current_leaf)?.deletion) {
      const go = this.selected(c, top.parent);
      this.setLeaf(c, go == null ? top.parent : this.descend(c, go));
    }
    this.deletions.set(deletion, { id, old, top });
    c.version++;
    const run = this.running.get(id);
    if (run?.reply && c.messages.get(run.reply).deletion) { this.running.delete(id); this.emit('chat://delta', { id: run.request, conversation: id, reply: run.reply, done: true, delta: '', status: 'stopped', cancelled: true, version: null }); }
    return { deletion, messages, version: c.version, current_leaf: c.current_leaf, undo_ms: this.undoMs };
  }
  chats_undo_delete_message({ id, deletion }) {
    const c = this.need(id), d = this.deletions.get(deletion);
    if (!d) throw this.error('chat_not_found');
    if (d.top.parent != null && c.messages.get(d.top.parent).deletion) throw this.error('chat_not_accepted', { detail: 'not accepted: a message above it is deleted as well' });
    this.deletions.delete(deletion);
    for (const m of c.messages.values()) if (m.deletion === deletion) m.deletion = null;
    this.setLeaf(c, d.old.leaf);
    c.version++;
    return this.meta(c);
  }
  chats_select({ id, message }) {
    this.writable(id);
    const c = this.need(id), m = c.messages.get(message);
    if (!m || m.deletion) throw this.error('chat_not_found');
    this.setLeaf(c, this.descend(c, message));
    c.version++;
    return this.get(id);
  }
  chats_fork({ id, message, title }) {
    const from = this.need(id);
    const c = this.seed({ title, target: from.target, temporary: id >= FakeChats.TEMPORARY, settings: structuredClone(from.settings) });
    for (const m of this.path(from, message)) this.add(c, c.current_leaf, m.role, m.content, { status: m.status, files: m.files, model: m.model, usage: m.usage });
    return this.meta(c);
  }
  chats_send(req) { return this.turn(req, 'send'); }
  chats_edit(req) { return this.turn(req, 'edit'); }
  chats_regenerate(req) { return this.turn(req, 'regenerate'); }
  chats_continue(req) { return this.turn(req, 'continue'); }
  chats_compact({ id, leaf, version }) {
    this.writable(id);
    const c = this.need(id);
    if (c.version !== version) throw this.error('chat_changed', { current: c.version });
    const path = this.path(c, leaf), question = path.findLastIndex((m) => m.role === 'user');
    if (question < 2 || path.at(-1).status !== 'done') throw this.error('chat_compact_unready');
    const request = this.begin(c, null, true);
    this.running.get(id).end = path[question].parent;
    return { request, conversation: id };
  }
  chat_cancel({ id }) {
    for (const [conversation, run] of this.running) {
      if (run.request !== id) continue;
      if (run.compacting) { this.compactEnd(conversation, { cancelled: true }); continue; }
      const c = this.conversations.get(conversation), m = run.reply != null ? c.messages.get(run.reply) : null;
      for (const call of m?.tools || []) {
        if (call.status !== 'awaiting' && call.status !== 'running') continue;
        Object.assign(call, { status: 'stopped', result: null, is_error: false, ms: null });
        this.emit('chat://tool', { id: run.request, conversation, reply: run.reply, call: structuredClone(call) });
      }
      this.end(conversation, 'stopped');
    }
  }
  chats_export() { return { cancelled: false, path: 'C:/chat.json' }; }
  chats_import() { return { cancelled: false, conversation: this.meta(this.seed({ title: 'Imported', turns: [['q', 'a']], imported_target: { kind: 'service', model: 'gpt-x', host: 'api.example.com' } })) }; }
}
