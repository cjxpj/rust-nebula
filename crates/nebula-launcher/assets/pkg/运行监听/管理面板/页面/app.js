(async function () {
  const nebula = await window.__nebulaReady
  const api = nebula.apiPost
  const $ = (id) => document.getElementById(id)

  const STORAGE_KEY = 'nebula.runtime-monitor.records.v1'
  const MAX_STORED = 200
  const MAX_RECORDS = 3000
  const PAGE_SIZE = 50

  const state = {
    enabled: false,
    timer: null,
    loading: false,
    records: new Map(),
    visible: PAGE_SIZE,
    lastGeneratedAt: 0,
    memoryTracked: false,
  }
  let toastTimer
  let persistTimer
  let loadObserver = null

  function toast(msg, isErr) {
    const el = $('toast')
    el.textContent = msg
    el.className = 'nb-toast' + (isErr ? ' err' : '')
    el.style.display = 'block'
    clearTimeout(toastTimer)
    toastTimer = setTimeout(() => {
      el.style.display = 'none'
    }, 2500)
  }

  function esc(v) {
    return String(v == null ? '' : v)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
  }

  function fmtBytes(n) {
    const v = Number(n) || 0
    if (v < 1024) return `${Math.round(v)} B`
    if (v < 1024 * 1024) return `${(v / 1024).toFixed(1)} KB`
    if (v < 1024 * 1024 * 1024) return `${(v / 1024 / 1024).toFixed(2)} MB`
    return `${(v / 1024 / 1024 / 1024).toFixed(2)} GB`
  }

  function fmtMs(ms) {
    const v = Number(ms) || 0
    if (v < 1000) return `${v.toFixed(v < 10 ? 2 : 1)} ms`
    return `${(v / 1000).toFixed(2)} s`
  }

  function fmtTime(ts) {
    if (!ts) return ''
    const d = new Date(Number(ts))
    if (Number.isNaN(d.getTime())) return ''
    return d.toLocaleTimeString('zh-CN', { hour12: false })
  }

  // 运行实例标识：只用启动时间与实例 id，运行中切换函数 / 词库路径时保持一致
  function makeKey(r) {
    return `${r.started_at || 0}:${r.id || 0}`
  }

  function normalizeRecord(raw) {
    const r = raw || {}
    return {
      key: r.key || makeKey(r),
      id: Number(r.id) || 0,
      running: !!r.running,
      thread: String(r.thread || ''),
      library: String(r.library || ''),
      dict: String(r.dict || ''),
      path: String(r.path || ''),
      function: String(r.function || ''),
      line: Number(r.line) || 0,
      line_text: String(r.line_text || ''),
      cpu_ms: Number(r.cpu_ms) || 0,
      cpu_percent: Number(r.cpu_percent) || 0,
      mem_bytes: Number(r.mem_bytes) || 0,
      mem_peak_bytes: Number(r.mem_peak_bytes) || 0,
      mem_source: String(r.mem_source || ''),
      duration_ms: Number(r.duration_ms) || 0,
      started_at: Number(r.started_at) || 0,
      ended_at: Number(r.ended_at) || 0,
      stack: Array.isArray(r.stack) ? r.stack : [],
      vars: Array.isArray(r.vars) ? r.vars : [],
      first_seen: Number(r.first_seen) || Date.now(),
      last_seen: Number(r.last_seen) || Date.now(),
    }
  }

  function sortedRecords() {
    return Array.from(state.records.values()).sort(
      (a, b) => b.started_at - a.started_at || b.id - a.id,
    )
  }

  function loadStoredRecords() {
    try {
      const raw = localStorage.getItem(STORAGE_KEY)
      if (!raw) return
      const arr = JSON.parse(raw)
      if (!Array.isArray(arr)) return
      for (const item of arr) {
        const rec = normalizeRecord(item)
        rec.running = false
        state.records.set(rec.key, rec)
      }
    } catch (e) {
      // 本地存储损坏时忽略，继续使用实时数据
    }
  }

  function persistNow() {
    try {
      const list = sortedRecords().slice(0, MAX_STORED)
      localStorage.setItem(STORAGE_KEY, JSON.stringify(list))
    } catch (e) {
      try {
        const list = sortedRecords()
          .slice(0, MAX_STORED)
          .map((r) => ({ ...r, vars: [] }))
        localStorage.setItem(STORAGE_KEY, JSON.stringify(list))
      } catch (e2) {
        // 存储空间不足时放弃本地持久化，不影响页面实时显示
      }
    }
  }

  function schedulePersist() {
    clearTimeout(persistTimer)
    persistTimer = setTimeout(persistNow, 300)
  }

  function pruneRecords() {
    if (state.records.size <= MAX_RECORDS) return
    const list = sortedRecords()
    const keep = new Set()
    for (const r of list) {
      if (keep.size >= MAX_RECORDS) break
      if (r.running) keep.add(r.key)
    }
    for (const r of list) {
      if (keep.size >= MAX_RECORDS) break
      keep.add(r.key)
    }
    for (const key of [...state.records.keys()]) {
      if (!keep.has(key)) state.records.delete(key)
    }
  }

  function markRunningStopped() {
    const now = Date.now()
    let changed = false
    for (const rec of state.records.values()) {
      if (rec.running) {
        rec.running = false
        rec.ended_at = rec.ended_at || now
        changed = true
      }
    }
    if (changed) schedulePersist()
  }

  function mergeSnapshot(data) {
    const now = Date.now()
    const runs = Array.isArray(data.runs) ? data.runs : []
    const seenKeys = new Set()
    for (const raw of runs) {
      const key = makeKey(raw)
      seenKeys.add(key)
      const prev = state.records.get(key)
      const rec = normalizeRecord({ ...raw, key })
      if (prev) {
        if (!rec.vars.length && prev.vars.length) rec.vars = prev.vars
        if (!rec.line_text && prev.line_text) rec.line_text = prev.line_text
        if (!rec.stack.length && prev.stack.length) rec.stack = prev.stack
        rec.first_seen = prev.first_seen
      } else {
        rec.first_seen = now
      }
      rec.last_seen = now
      if (!rec.running && !rec.ended_at) rec.ended_at = now
      state.records.set(key, rec)
    }
    // 之前捕获到的运行实例即使此刻快照里已结束或已过期，也保留在前端记录里
    for (const rec of state.records.values()) {
      if (seenKeys.has(rec.key)) continue
      if (rec.running) {
        rec.running = false
        rec.ended_at = rec.ended_at || rec.last_seen || now
      }
    }
    pruneRecords()
    schedulePersist()
  }

  function captureOpen(root) {
    const keys = new Set()
    root.querySelectorAll('details[data-k][open]').forEach((d) => keys.add(d.dataset.k))
    return keys
  }

  function restoreOpen(root, keys) {
    if (!keys.size) return
    root.querySelectorAll('details[data-k]').forEach((d) => {
      if (keys.has(d.dataset.k)) d.open = true
    })
  }

  function varHtml(v, depth, key) {
    const kids = Array.isArray(v.children) ? v.children : []
    let html =
      `<div class="var-block">` +
      `<div class="var-row">` +
      `<span class="var-name">${esc(v.name)}</span>` +
      `<span class="var-type">${esc(v.type || '')}</span>` +
      `<span class="var-val">${esc(v.shown == null ? '' : v.shown)}</span>` +
      `</div>`
    if (v.note) html += `<div class="var-note">${esc(v.note)}</div>`
    if (kids.length && depth < 12) {
      html +=
        `<div class="var-kids">` +
        kids.map((k, i) => varHtml(k, depth + 1, `${key}/${i}`)).join('') +
        `</div>`
    }
    return html + `</div>`
  }

  function scopeHtml(scope, runKey, si) {
    const vars = scope.vars || []
    if (!vars.length && !scope.note) return ''
    return (
      `<div class="scope">` +
      `<div class="scope-title"><span>${esc(scope.name)}</span><span class="nb-tag">${vars.length} 项</span></div>` +
      (scope.note ? `<div class="nb-hint">${esc(scope.note)}</div>` : '') +
      `<div class="vars">${vars.map((v, i) => varHtml(v, 0, `${runKey}:${si}:${i}`)).join('')}</div>` +
      `</div>`
    )
  }

  function stackHtml(run) {
    const stack = run.stack || []
    if (stack.length <= 1) return ''
    const lines = stack
      .map((f, i) => {
        const cur = i === stack.length - 1
        const loc = f.line > 0 ? `${f.dict || f.path || ''}:${f.line}` : f.dict || f.path || ''
        return `<div class="stack-line${cur ? ' current' : ''}">${cur ? '▶ ' : '  '}${esc(f.function || '运行')}${loc ? ` (${esc(loc)})` : ''}</div>`
      })
      .join('')
    return (
      `<details class="run-detail" data-k="stack-${esc(run.key)}">` +
      `<summary>调用栈（${stack.length} 层）</summary><div class="stack-block">${lines}</div></details>`
    )
  }

  function runTitleHtml(r) {
    const label = esc(r.function || '运行')
    const path = r.dict || r.path || ''
    if (!path) return `<span class="run-fn">${label}</span>`
    const line = Number(r.line) || 0
    const title = `在面板中打开 ${path}${line > 0 ? ':' + line : ''}`
    return (
      `<button type="button" class="run-fn run-fn-link" data-open-path="${esc(path)}" data-open-line="${line}" title="${esc(title)}">${label}</button>`
    )
  }

  function runHtml(r) {
    const active = Boolean(r.running)
    const lineTag = r.line > 0 ? `第 ${r.line} 行` : '未进入代码行'
    const code = r.line_text
      ? `<pre class="code"><code><span class="ln">${r.line}</span>${esc(r.line_text)}</code></pre>`
      : ''
    const scopes = (r.vars || []).map((s, i) => scopeHtml(s, r.key, i)).join('')
    const varCount = (r.vars || []).reduce((n, s) => n + ((s.vars || []).length || 0), 0)
    const varsBlock = scopes
      ? `<div class="vars-wrap">${scopes}</div>`
      : `<div class="nb-hint">暂无运行变量</div>`
    const mem = fmtBytes(r.mem_bytes)
    const peak =
      Number(r.mem_peak_bytes) > Number(r.mem_bytes)
        ? ` / 峰值 ${fmtBytes(r.mem_peak_bytes)}`
        : ''
    const percent = Number(r.cpu_percent || 0).toFixed(2)
    return (
      `<article class="run ${active ? 'active' : 'done'}">` +
      `<div class="run-head">` +
      `<div class="run-title">` +
      `<span class="nb-badge ${active ? 'on' : ''}">${active ? '运行中' : '已结束'}</span>` +
      runTitleHtml(r) +
      `<span class="run-lib">${esc(r.library || '脚本')}</span>` +
      `</div>` +
      `<div class="run-metrics">` +
      `<span class="metric">CPU ${fmtMs(r.cpu_ms)} · ${percent}%</span>` +
      `<span class="metric">内存 ${mem}${peak}</span>` +
      `<span class="metric">耗时 ${fmtMs(r.duration_ms)}</span>` +
      `</div>` +
      `</div>` +
      `<div class="run-sub">` +
      `<span class="mono">${esc(r.dict || r.path || '未知词库')}</span>` +
      `<span class="nb-tag info">${lineTag}</span>` +
      `<span class="nb-tag off">#${r.id}</span>` +
      `<span class="nb-tag off">${esc(r.thread || '')}</span>` +
      `</div>` +
      code +
      stackHtml(r) +
      `<details class="run-detail" data-k="vars-${esc(r.key)}">` +
      `<summary>运行变量（${varCount} 项）${r.mem_source === 'estimate' ? ' · 内存为变量估算' : ''}</summary>` +
      varsBlock +
      `</details>` +
      `</article>`
    )
  }

  function renderLibraries(activeRuns) {
    const map = new Map()
    for (const r of activeRuns) {
      const name = r.library || '脚本'
      let item = map.get(name)
      if (!item) {
        item = { name, runs: 0, cpu_ms: 0, mem_bytes: 0, dicts: new Set() }
        map.set(name, item)
      }
      item.runs += 1
      item.cpu_ms += Number(r.cpu_ms) || 0
      item.mem_bytes += Number(r.mem_bytes) || 0
      const dict = r.dict || r.path || ''
      if (dict) item.dicts.add(dict)
    }
    const libs = Array.from(map.values()).sort(
      (a, b) => b.cpu_ms - a.cpu_ms || b.mem_bytes - a.mem_bytes,
    )
    if (!libs.length) return `<div class="empty">当前没有正在运行的库</div>`
    return libs
      .map(
        (l) =>
          `<div class="lib-card">` +
          `<div class="lib-head"><strong>${esc(l.name)}</strong><span class="nb-tag info">${l.runs} 个实例</span></div>` +
          `<div class="lib-metrics"><span>CPU ${fmtMs(l.cpu_ms)}</span><span>内存 ${fmtBytes(l.mem_bytes)}</span></div>` +
          `<div class="lib-dicts">${Array.from(l.dicts)
            .map((d) => `<span class="dict-chip mono">${esc(d)}</span>`)
            .join('')}</div>` +
          `</div>`,
      )
      .join('')
  }

  function disconnectLoadObserver() {
    if (loadObserver) {
      loadObserver.disconnect()
      loadObserver = null
    }
  }

  function setupLazy(total) {
    const wrap = $('loadMoreWrap')
    const btn = $('loadMoreBtn')
    const remain = total - state.visible
    if (remain <= 0) {
      wrap.hidden = true
      disconnectLoadObserver()
      return
    }
    wrap.hidden = false
    btn.textContent = `加载更多（剩余 ${remain} 条）`
    disconnectLoadObserver()
    if ('IntersectionObserver' in window) {
      loadObserver = new IntersectionObserver(
        (entries) => {
          if (entries.some((e) => e.isIntersecting)) loadMore()
        },
        { root: null, rootMargin: '120px' },
      )
      loadObserver.observe(wrap)
    }
  }

  function loadMore() {
    const total = state.records.size
    if (state.visible >= total) return
    state.visible += PAGE_SIZE
    render()
  }

  function render() {
    const sorted = sortedRecords()
    const active = sorted.filter((r) => r.running)
    const libNames = new Set(active.map((r) => r.library || '脚本'))
    const cpuMs = active.reduce((n, r) => n + (Number(r.cpu_ms) || 0), 0)
    const cpuPct = active.reduce((n, r) => n + (Number(r.cpu_percent) || 0), 0)
    const memBytes = active.reduce((n, r) => n + (Number(r.mem_bytes) || 0), 0)
    const memPeak = active.reduce((n, r) => n + (Number(r.mem_peak_bytes) || 0), 0)

    $('statActive').textContent = String(active.length)
    $('statActiveSub').textContent = `共 ${sorted.length} 条记录`
    $('statLibs').textContent = String(libNames.size)
    $('statLibsSub').textContent = `${active.length} 个运行实例`
    $('statCpu').textContent = fmtMs(cpuMs)
    $('statCpuSub').textContent = `平均 ${cpuPct.toFixed(1)}%`
    $('statMem').textContent = fmtBytes(memBytes)
    $('statMemSub').textContent = `${state.memoryTracked ? '分配器统计' : '变量估算'} · 峰值 ${fmtBytes(memPeak)}`
    $('updatedAt').textContent = state.lastGeneratedAt
      ? `更新于 ${fmtTime(state.lastGeneratedAt)}${state.enabled ? '' : ' · 已暂停采集'}`
      : ''

    $('offHint').style.display = state.enabled ? 'none' : 'block'
    $('content').hidden = !state.enabled && sorted.length === 0
    $('libList').innerHTML = renderLibraries(active)

    const shown = Math.min(state.visible, sorted.length)
    $('recordInfo').textContent = `显示 ${shown} / ${sorted.length} 条${state.enabled ? '' : '（采集已暂停）'}`

    const runList = $('runList')
    const openKeys = captureOpen(runList)
    const slice = sorted.slice(0, state.visible)
    runList.innerHTML = slice.length
      ? slice.map(runHtml).join('')
      : `<div class="empty">暂无运行记录</div>`
    restoreOpen(runList, openKeys)
    setupLazy(sorted.length)
  }

  function startPolling() {
    if (state.timer) return
    state.timer = setInterval(() => {
      loadData(true)
    }, 1000)
  }

  function stopPolling() {
    if (state.timer) {
      clearInterval(state.timer)
      state.timer = null
    }
  }

  function applyEnabledUI() {
    $('enabled').checked = state.enabled
    const badge = $('stateBadge')
    badge.textContent = state.enabled ? '监听中' : '未开启'
    badge.className = 'nb-badge' + (state.enabled ? ' on' : '')
    if (state.enabled) {
      startPolling()
    } else {
      stopPolling()
      markRunningStopped()
    }
    render()
  }

  async function loadData(silent) {
    if (!state.enabled || state.loading) return
    state.loading = true
    try {
      const data = await api({ type: 'monitor_data' }, { noRetry: true })
      if (data && data.enabled === false) {
        state.enabled = false
        applyEnabledUI()
        return
      }
      state.lastGeneratedAt = Number(data?.generated_at) || Date.now()
      state.memoryTracked = Boolean(data?.memory_tracked)
      mergeSnapshot(data || {})
      render()
    } catch (e) {
      if (!silent) toast(e?.message || '读取运行监听数据失败', true)
      else $('updatedAt').textContent = '刷新失败：' + (e?.message || e)
    } finally {
      state.loading = false
    }
  }

  async function loadStatus() {
    try {
      const st = await api({ type: 'monitor_status' }, { noRetry: true })
      state.enabled = Boolean(st && st.enabled)
      applyEnabledUI()
      if (state.enabled) await loadData(true)
    } catch (e) {
      toast(e?.message || '读取运行监听状态失败', true)
      render()
    }
  }

  function closeMenu() {
    $('menuPop').hidden = true
  }

  function saveRecords() {
    closeMenu()
    const list = sortedRecords()
    if (!list.length) {
      toast('暂无记录可保存')
      return
    }
    const payload = {
      exported_at: Date.now(),
      exported_at_text: new Date().toISOString(),
      count: list.length,
      records: list,
    }
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' })
    const url = URL.createObjectURL(blob)
    const d = new Date()
    const pad = (n) => String(n).padStart(2, '0')
    const name = `运行监听记录-${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}.json`
    const a = document.createElement('a')
    a.href = url
    a.download = name
    document.body.appendChild(a)
    a.click()
    a.remove()
    setTimeout(() => URL.revokeObjectURL(url), 1000)
    persistNow()
    toast('记录已保存')
  }

  async function deleteRecords() {
    closeMenu()
    state.records.clear()
    state.visible = PAGE_SIZE
    disconnectLoadObserver()
    try {
      localStorage.removeItem(STORAGE_KEY)
    } catch (e) {
      // 忽略存储清理失败
    }
    render()
    try {
      await api({ type: 'monitor_clear' }, { noRetry: true })
    } catch (e) {
      // 服务端清理失败不影响前端记录删除
    }
    toast('记录已删除')
  }

  $('enabled').onchange = async (ev) => {
    const on = ev.target.checked
    ev.target.disabled = true
    try {
      const st = await api({ type: 'monitor_save', data: { enabled: on } }, { noRetry: true })
      state.enabled = Boolean(st && st.enabled)
      if (state.enabled !== on) state.enabled = on
      applyEnabledUI()
      toast(on ? '运行监听已开启' : '运行监听已关闭')
      if (state.enabled) await loadData(true)
    } catch (e) {
      ev.target.checked = state.enabled
      toast(e?.message || '切换运行监听失败', true)
    } finally {
      ev.target.disabled = false
    }
  }

  $('menuBtn').onclick = (ev) => {
    ev.stopPropagation()
    $('menuPop').hidden = !$('menuPop').hidden
  }
  document.addEventListener('click', (ev) => {
    if (!$('menuWrap').contains(ev.target)) closeMenu()
  })
  $('saveRecords').onclick = saveRecords
  $('deleteRecords').onclick = deleteRecords
  $('loadMoreBtn').onclick = loadMore

  $('runList').addEventListener('click', (ev) => {
    const btn = ev.target.closest('[data-open-path]')
    if (!btn) return
    ev.preventDefault()
    const path = btn.dataset.openPath || ''
    const line = Number(btn.dataset.openLine) || 0
    if (!path) return
    if (typeof nebula.openFile !== 'function') {
      toast('当前面板不支持打开文件', true)
      return
    }
    const ok = nebula.openFile(path, line)
    if (ok === false) toast(`无法打开文件：${path}`, true)
  })

  loadStoredRecords()
  applyEnabledUI()
  await loadStatus()
})()
