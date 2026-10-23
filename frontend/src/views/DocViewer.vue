<template>
  <div class="doc-viewer">
    <div v-if="loading && !docHtml" class="doc-loading">加载文档中...</div>
    <template v-else>
      <!-- 搜索栏 -->
      <div class="search-bar">
        <div class="search-row">
          <ElInput
            v-model="searchText"
            placeholder="搜索全部文档..."
            clearable
            :prefix-icon="Search"
            size="default"
            class="search-input"
            @keydown.enter="jumpToNext"
            @focus="searchFocused = true"
            @blur="searchFocused = false"
          >
            <template #suffix v-if="searchText && matchCount > 0">
              <span class="match-nav">
                <span class="match-idx">{{ currentMatchIdx + 1 }}/{{ matchCount }}</span>
                <ElButton link size="small" @mousedown.prevent @click="jumpToPrev">
                  <ElIcon><ArrowUp /></ElIcon>
                </ElButton>
                <ElButton link size="small" @mousedown.prevent @click="jumpToNext">
                  <ElIcon><ArrowDown /></ElIcon>
                </ElButton>
              </span>
            </template>
          </ElInput>
          <ElButton :icon="Download" @click="downloadDoc">下载全部文档</ElButton>
        </div>
        <!-- 搜索结果列表：跨篇搜索（说明文档已拆成多篇），点结果切到对应篇章并定位 -->
        <div v-if="searchFocused && searchText.trim()" class="search-results">
          <div v-if="searching" class="search-tip">搜索中...</div>
          <div v-else-if="!matchCount" class="search-tip">未找到「{{ searchText.trim() }}」</div>
          <div
            v-for="(item, idx) in hits"
            :key="item.path + '#' + item.index"
            class="search-result-item"
            :class="{ active: idx === currentMatchIdx }"
            @mousedown.prevent
            @click="jumpTo(idx)"
          >
            <span class="result-num">{{ idx + 1 }}</span>
            <span class="result-text">
              <span class="result-doc">{{ item.title }}</span>
              <span v-html="snippetHtml(item.snippet)"></span>
            </span>
          </div>
        </div>
      </div>

      <!-- 主体区域 -->
      <div class="doc-body">
        <!-- 左侧文档树：说明文档已拆成多篇，这里列出全部篇章并按分组归拢 -->
        <aside v-if="!isMobile" class="doc-tree">
          <div class="doc-tree-title">文档</div>
          <div class="doc-tree-scroll">
            <div v-for="g in docGroups" :key="g.name" class="doc-tree-group">
              <div class="doc-tree-group-name">{{ g.name }}</div>
              <div
                v-for="d in g.docs"
                :key="d.path"
                :class="['doc-tree-item', { active: d.path === currentPath }]"
                :title="d.title"
                @click="selectDoc(d.path)"
              >
                {{ docLabel(d) }}
              </div>
            </div>
          </div>
        </aside>
        <div class="doc-main">
          <div v-if="error" class="doc-error">{{ error }}</div>
          <div
            ref="contentRef"
            class="doc-content"
            v-html="displayHtml"
            @scroll.passive="onContentScroll"
            @click="onContentClick"
          ></div>
          <div class="chapter-nav">
            <div class="chapter-nav-group">
              <ElButton link :disabled="!hasPrev" @click="goChapter(-1)">
                <ElIcon><ArrowLeft /></ElIcon>上一章
              </ElButton>
              <ElButton link :disabled="!hasNext" @click="goChapter(1)">
                下一章<ElIcon><ArrowRight /></ElIcon>
              </ElButton>
            </div>
            <span class="chapter-current" :title="curChapterName">{{ curChapterName }}</span>
            <div class="chapter-nav-group">
              <ElButton link :disabled="atDocTop" @click="backToTop">
                回到顶部<ElIcon><Top /></ElIcon>
              </ElButton>
            </div>
          </div>
        </div>
        <aside v-if="!isMobile" class="toc-sidebar">
          <div class="toc-title">目录</div>
          <nav class="toc-nav">
            <a
              v-for="(item, idx) in tocItems"
              :key="item.id"
              :class="['toc-item', 'toc-' + item.level, { active: idx === activeTocIdx }]"
              :href="'#' + item.id"
              @click.prevent="scrollToHeading(item.id)"
            >
              {{ item.text }}
            </a>
          </nav>
        </aside>
        <!-- 手机端侧栏浮动按钮 -->
        <button
          v-if="isMobile && (docList.length || tocItems.length)"
          type="button"
          class="toc-fab"
          aria-label="打开文档目录"
          @click="tocDrawerVisible = true"
        >
          <ElIcon :size="20"><List /></ElIcon>
        </button>
      </div>

      <!-- 手机端侧栏抽屉：文档树 / 本页目录分成两个页签（电脑端目录是常驻右栏，
           手机上直接串在长文档列表下面会翻不到，故平级成页签） -->
      <ElDrawer
        v-model="tocDrawerVisible"
        direction="rtl"
        size="280px"
        :with-header="true"
        title="文档"
        @opened="onDrawerOpened"
      >
        <div v-if="tocItems.length" class="drawer-tabs">
          <button
            type="button"
            :class="['drawer-tab', { active: drawerTab === 'doc' }]"
            @click="drawerTab = 'doc'"
          >
            文档
          </button>
          <button
            type="button"
            :class="['drawer-tab', { active: drawerTab === 'toc' }]"
            @click="switchDrawerTab('toc')"
          >
            本页目录
          </button>
        </div>
        <div ref="drawerBodyRef" class="drawer-body">
          <div v-show="showDocPane" class="drawer-tree">
            <div v-for="g in docGroups" :key="g.name" class="doc-tree-group">
              <div class="doc-tree-group-name">{{ g.name }}</div>
              <div
                v-for="d in g.docs"
                :key="d.path"
                :class="['doc-tree-item', { active: d.path === currentPath }]"
                @click="onDrawerDocSelect(d.path)"
              >
                {{ docLabel(d) }}
              </div>
            </div>
          </div>
          <nav v-show="showTocPane" class="toc-drawer-nav">
            <a
              v-for="(item, idx) in tocItems"
              :key="item.id"
              :class="['toc-item', 'toc-' + item.level, { active: idx === activeTocIdx }]"
              :href="'#' + item.id"
              @click.prevent="onTocDrawerSelect(item.id)"
            >
              {{ item.text }}
            </a>
          </nav>
        </div>
      </ElDrawer>
    </template>
  </div>
</template>

<script setup>
import { ref, computed, nextTick, onMounted, onBeforeUnmount, watch, inject } from 'vue'
import { Search, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Top, List, Download } from '@element-plus/icons-vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { getCachedDoc, setCachedDoc, getCachedDocList, setCachedDocList } from '@/docCache.js'
import { setPendingDicCode } from '@/dicDebugBridge.js'

// 文档页 → 词库调试页 的跳转入口（HomeView 提供）
const navigate = inject('navigate', null)

const docHtml = ref('')
const loading = ref(true)
const error = ref('')
const searchText = ref('')
const searchFocused = ref(false)
const contentRef = ref(null)

// 跨篇搜索：说明文档已拆成多篇，只对当前篇的 HTML 做高亮会漏掉其它篇的内容。
// 命中列表由后端 search_dic_doc 给出（所在篇、篇内序号、上下文片段）；
// 当前篇内的高亮仍在本地做，data-idx 与后端序号同口径（都按篇内出现顺序）。
const hits = ref([])
const searching = ref(false)
const matchCount = computed(() => hits.value.length)
const currentMatchIdx = ref(0)
let searchTimer = null
// 命中不在当前篇时：先切篇，等正文渲染完成后再按这个篇内序号定位高亮
let pendingJump = null

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()
const tocDrawerVisible = ref(false)

// 抽屉里文档树与目录分成两个页签：目录在电脑端是常驻右栏，手机上若串在长文档列表下面很难翻到
const drawerTab = ref('doc')
const drawerBodyRef = ref(null)
const showTocPane = computed(() => tocItems.value.length > 0 && drawerTab.value === 'toc')
const showDocPane = computed(() => !showTocPane.value)

// 把当前项滚到抽屉可见区域（电脑端目录的当前项始终在视野内）
function scrollDrawerToActive(selector) {
  nextTick(() => {
    const el = drawerBodyRef.value?.querySelector?.(selector)
    if (el) el.scrollIntoView({ block: 'center' })
  })
}

// 抽屉打开时按当前滚动位置刷新高亮，并把当前项定位到视野内
function onDrawerOpened() {
  syncNav()
  scrollDrawerToActive(
    drawerTab.value === 'toc'
      ? '.toc-drawer-nav .toc-item.active'
      : '.drawer-tree .doc-tree-item.active'
  )
}

function switchDrawerTab(tab) {
  drawerTab.value = tab
  if (tab === 'toc') scrollDrawerToActive('.toc-drawer-nav .toc-item.active')
}

function onTocDrawerSelect(id) {
  tocDrawerVisible.value = false
  nextTick(() => scrollToHeading(id))
}

// 抽屉里点了另一篇：先关抽屉再换篇
function onDrawerDocSelect(path) {
  tocDrawerVisible.value = false
  selectDoc(path)
}

/* ================= TOC 解析 ================= */
const tocItems = computed(() => {
  if (!docHtml.value) return []
  const items = []
  const regex = /<h([1-3])[^>]*>(.*?)<\/h[1-3]>/gi
  let match
  let idIdx = 0
  while ((match = regex.exec(docHtml.value)) !== null) {
    const level = match[1]
    const text = match[2].replace(/<[^>]+>/g, '')
    idIdx++
    items.push({
      id: 'toc-' + idIdx,
      level: 'h' + level,
      text,
    })
  }
  return items
})

function scrollToHeading(id) {
  const allHeadings = contentRef.value?.querySelectorAll?.('h1, h2, h3')
  const idx = parseInt(id.replace('toc-', '')) - 1
  if (allHeadings && allHeadings[idx]) {
    allHeadings[idx].scrollIntoView({ behavior: 'smooth', block: 'start' })
  }
}

/* ================= 搜索（跨篇命中 + 当前篇高亮） ================= */
const displayHtml = computed(() => {
  if (!docHtml.value) return ''
  const kw = searchText.value.trim()
  const html = kw ? highlightText(docHtml.value, kw) : docHtml.value
  return decorateExamples(html)
})

// 给可运行的示例代码块加「试一试」按钮：点击后把代码送进词库调试页，
// 以沙箱模式自动运行一次（文件 / 网络 / 进程类调用会被后端拦截）。
function decorateExamples(html) {
  return html.replace(/<pre(\s[^>]*)?>([\s\S]*?)<\/pre>/gi, (all, attrs, inner) => {
    const text = inner.replace(/<[^>]+>/g, '')
    if (!isRunnableExample(text)) return all
    return (
      '<div class="doc-example">' +
      '<div class="doc-example-bar"><span class="doc-example-label">示例</span>' +
      '<button type="button" class="doc-try-btn" title="在词库调试页以沙箱模式运行">试一试</button></div>' +
      `<pre${attrs || ''}>${inner}</pre>` +
      '</div>'
    )
  })
}

// 判断代码块是否是可执行示例（排除单纯展示输出/ASCII 艺术的块）。
function isRunnableExample(text) {
  const t = text.replace(/\r/g, '')
  if (/\$[^$\n]+\$/.test(t)) return true
  if (/^\s*\[(f|函数|公开函数|G)\]/m.test(t)) return true
  return /^\s*(如果|否则如果|匹配|循环|遍历|死循环|try|JSON):/m.test(t)
}

function onContentClick(e) {
  const btn = e.target && e.target.closest ? e.target.closest('.doc-try-btn') : null
  if (!btn) return
  const wrap = btn.closest('.doc-example')
  const codeEl = wrap && wrap.querySelector('pre code, pre')
  const code = codeEl ? codeEl.textContent : ''
  if (!code.trim()) return
  // 固定使用临时词库路径，避免覆盖用户自己的词库；词库调试页运行前会自动保存到这里
  setPendingDicCode({
    path: 'private/doc_example.n',
    code,
    sandbox: true,
    autoRun: true,
  })
  if (navigate) {
    navigate('dic-debug')
  } else {
    ElMessage.warning('无法打开词库调试页')
  }
}

// 当前篇内高亮：只替换 HTML 文本节点里的关键词，并给每个命中标上篇内序号 data-idx
function highlightText(html, keyword) {
  const escaped = keyword.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  let count = 0
  const regex = new RegExp(`(>)([^<]*?)(${escaped})([^<]*?)(<)`, 'gi')
  return html.replace(regex, (_, p1, p2, p3, p4, p5) => {
    count++
    return `${p1}${p2}<mark class="search-highlight" data-idx="${count - 1}">${p3}</mark>${p4}${p5}`
  })
}

// 结果列表的片段是纯文本，先转义再高亮，避免片段里的 <X1> 之类被当标签
function snippetHtml(text) {
  const escaped = (text || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
  const kw = searchText.value.trim().replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  if (!kw) return escaped
  return escaped.replace(new RegExp(kw, 'gi'), (m) => `<mark>${m}</mark>`)
}

// 输入后防抖请求后端做跨篇搜索（搜索词又变了就丢弃过期结果）
watch(searchText, (val) => {
  if (searchTimer) clearTimeout(searchTimer)
  const kw = (val || '').trim()
  if (!kw) {
    hits.value = []
    currentMatchIdx.value = 0
    return
  }
  searchTimer = setTimeout(() => runSearch(kw), 200)
})

async function runSearch(keyword) {
  searching.value = true
  try {
    const data = await apiPost({ type: 'search_dic_doc', data: { keyword } })
    if (searchText.value.trim() !== keyword) return
    hits.value = data.hits || []
    // 默认停在当前篇里的第一条命中；当前篇没有命中就停在结果列表第一条，不自动切篇
    const localIdx = hits.value.findIndex((h) => h.path === currentPath.value)
    currentMatchIdx.value = localIdx >= 0 ? localIdx : 0
    if (localIdx >= 0) scrollToMark(hits.value[localIdx].index)
  } catch (e) {
    ElMessage.error('搜索失败: ' + e.message)
  } finally {
    searching.value = false
  }
}

// 跳到第 idx 条命中：命中在别的篇章时先切篇，正文渲染完成后再定位高亮
function jumpTo(idx) {
  const hit = hits.value[idx]
  if (!hit) return
  currentMatchIdx.value = idx
  if (hit.path && hit.path !== currentPath.value) {
    pendingJump = hit.index
    loadDoc(hit.path)
    return
  }
  scrollToMark(hit.index)
}

// 定位到当前篇内第 index 个高亮（与后端命中序号同口径）
function scrollToMark(index) {
  nextTick(() => {
    const el = contentRef.value?.querySelector?.(`mark[data-idx="${index}"]`)
    if (el) {
      el.scrollIntoView({ behavior: 'smooth', block: 'center' })
    }
  })
}

function jumpToNext() {
  if (!hits.value.length) return
  jumpTo((currentMatchIdx.value + 1) % hits.value.length)
}

function jumpToPrev() {
  if (!hits.value.length) return
  jumpTo((currentMatchIdx.value - 1 + hits.value.length) % hits.value.length)
}

// 清空搜索词时，displayHtml 从高亮版变回原始 HTML，v-html 重建会导致滚动位置归零；
// 这里在重建前记录滚动位置，重建后恢复，避免“点 X 回到顶部”。
watch(searchText, (val, oldVal) => {
  const wasSearching = !!oldVal && !!oldVal.trim()
  const isCleared = !val || !val.trim()
  if (!wasSearching || !isCleared) return
  const el = contentRef.value
  const top = el ? el.scrollTop : 0
  nextTick(() => {
    if (contentRef.value) contentRef.value.scrollTop = top
  })
})

/* ================= 目录跟随高亮 ================= */
const activeTocIdx = ref(0)
const curChapterIdx = ref(0)
const atDocTop = ref(true)
let headSpans = []
let chapterIdxInSpans = []

// 计算各标题在滚动内容中的纵向位置（内容重绘/尺寸变化后重建）
function refreshSpans() {
  headSpans = []
  chapterIdxInSpans = []
  const el = contentRef.value
  if (!el || !el.querySelectorAll) return
  const rect = el.getBoundingClientRect()
  const heads = el.querySelectorAll('h1, h2, h3')
  for (let i = 0; i < heads.length; i++) {
    headSpans.push({ top: heads[i].getBoundingClientRect().top - rect.top + el.scrollTop })
    if (heads[i].tagName === 'H2') chapterIdxInSpans.push(i)
  }
  syncNav()
}

// 滚动/重绘后同步：目录高亮、当前章节、回到顶部可用态
function syncNav() {
  const el = contentRef.value
  if (!el) return
  atDocTop.value = el.scrollTop < 8
  if (!headSpans.length || !chapterIdxInSpans.length) {
    activeTocIdx.value = 0
    curChapterIdx.value = -1
    return
  }
  const y = el.scrollTop + 96
  const bottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 4

  let h = 0
  for (let i = 0; i < headSpans.length; i++) {
    if (headSpans[i].top <= y) h = i
  }
  if (bottom) h = headSpans.length - 1
  activeTocIdx.value = h

  let ci = 0
  for (let k = 0; k < chapterIdxInSpans.length; k++) {
    if (headSpans[chapterIdxInSpans[k]].top <= y) ci = k
  }
  if (bottom) ci = chapterIdxInSpans.length - 1
  curChapterIdx.value = ci
}

function onContentScroll() {
  syncNav()
}

/* ================= 章节翻页 ================= */
const chapters = computed(() => tocItems.value.filter((it) => it.level === 'h2'))
const hasPrev = computed(() => curChapterIdx.value > 0)
const hasNext = computed(
  () => curChapterIdx.value >= 0 && curChapterIdx.value < chapters.value.length - 1
)
const curChapterName = computed(() =>
  curChapterIdx.value >= 0 && chapters.value[curChapterIdx.value]
    ? chapters.value[curChapterIdx.value].text
    : '文档开始'
)

function goChapter(delta) {
  const el = contentRef.value
  if (!el) return
  if (!headSpans.length || !chapterIdxInSpans.length) refreshSpans()
  if (!chapterIdxInSpans.length || !chapters.value.length) return
  const ci = Math.min(Math.max(curChapterIdx.value + delta, 0), chapters.value.length - 1)
  const target = headSpans[chapterIdxInSpans[ci]]
  el.scrollTo({ top: Math.max(target.top - 84, 0), behavior: 'smooth' })
}

function backToTop() {
  const el = contentRef.value
  if (el) el.scrollTo({ top: 0, behavior: 'smooth' })
}

/* ================= 内容变化时重建标题定位 ================= */
function refreshDocNav() {
  nextTick(refreshSpans)
}
watch(docHtml, refreshDocNav)
watch(searchText, refreshDocNav)
onMounted(() => {
  window.addEventListener('resize', refreshDocNav)
  nextTick(refreshSpans)
})
onBeforeUnmount(() => window.removeEventListener('resize', refreshDocNav))

/* ================= 加载文档 ================= */
// 说明文档已拆成多篇（见服务端内置资源 docs/）：左侧文档树列出全部篇章，点击切换时按资源路径取单篇，
// 每篇单独缓存，来回切换不重复请求；取不到指定篇时后端返回第一篇，作为文档页的默认首页。
const docList = ref([])
const currentPath = ref('')
const currentTitle = ref('')
const currentGroup = ref('')

// 按分组归拢清单（清单已按资源路径排序，这里只分组、保持原顺序）
const docGroups = computed(() => {
  const groups = []
  const index = new Map()
  for (const d of docList.value) {
    const name = d.group || '其他'
    let i = index.get(name)
    if (i === undefined) {
      i = groups.length
      index.set(name, i)
      groups.push({ name, docs: [] })
    }
    groups[i].docs.push(d)
  }
  return groups
})

// 文档树条目显示名：优先用正文一级标题，缺失时回退到资源路径末段（去掉序号前缀与 .md）
function docLabel(d) {
  if (d.title) return d.title
  const name = (d.path || '').split('/').pop() || d.path
  return name.replace(/\.md$/, '').replace(/^\d+[-.]/, '')
}

async function fetchDocList() {
  if (getCachedDocList() !== null) {
    docList.value = getCachedDocList()
    return
  }
  try {
    const data = await apiPost({ type: 'get_dic_doc_list' })
    docList.value = data.list || []
    setCachedDocList(docList.value)
  } catch (e) {
    ElMessage.error('加载文档目录失败: ' + e.message)
  }
}

// 切换当前篇：重建正文。搜索词保留（跨篇搜索点结果切篇后要继续高亮），
// pendingJump 有值时定位到该条命中，否则回到篇首。
function applyDoc(entry) {
  currentPath.value = entry.path || ''
  currentTitle.value = entry.title || ''
  currentGroup.value = entry.group || ''
  docHtml.value = entry.html
  loading.value = false
  const jump = pendingJump
  pendingJump = null
  nextTick(() => {
    if (jump === null) {
      if (contentRef.value) contentRef.value.scrollTop = 0
    } else {
      scrollToMark(jump)
    }
    refreshSpans()
  })
}

async function loadDoc(doc = '') {
  const cached = getCachedDoc(doc)
  if (cached) {
    error.value = ''
    applyDoc(cached)
    return
  }
  loading.value = true
  error.value = ''
  try {
    const data = await apiPost({ type: 'get_dic_doc', data: { doc } })
    const entry = {
      html: data.content || '',
      path: data.path || '',
      title: data.title || '',
      group: data.group || '',
    }
    setCachedDoc(doc, entry)
    // 未指定篇时后端给的是第一篇：再按返回的路径缓存一份，之后点该篇可直接命中
    if (!doc && entry.path) setCachedDoc(entry.path, entry)
    applyDoc(entry)
  } catch (e) {
    error.value = '加载文档失败: ' + e.message
  } finally {
    loading.value = false
  }
}

function selectDoc(path) {
  if (!path || path === currentPath.value) return
  loadDoc(path)
}

onMounted(() => {
  fetchDocList()
  loadDoc()
})

/* ================= 下载全部文档（打包成 zip） ================= */
async function downloadDoc() {
  try {
    const data = await apiPost({ type: 'download_dic_docs' }, { timeout: 30000 })
    const bin = atob(data.content || '')
    const bytes = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
    const url = URL.createObjectURL(new Blob([bytes], { type: 'application/zip' }))
    const a = document.createElement('a')
    a.href = url
    a.download = data.name || 'nebula-docs.zip'
    document.body.appendChild(a)
    a.click()
    document.body.removeChild(a)
    URL.revokeObjectURL(url)
  } catch (e) {
    ElMessage.error('下载文档失败: ' + e.message)
  }
}
</script>

<style scoped>
.doc-viewer {
  height: 100%;
  padding: 16px 24px;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  box-sizing: border-box;
}

/* ===== 搜索栏 ===== */
.search-bar {
  flex-shrink: 0;
  margin-bottom: 12px;
}

.search-row {
  max-width: 500px;
  display: flex;
  align-items: center;
  gap: 8px;
}

.search-input {
  flex: 1;
  min-width: 0;
}

.match-nav {
  display: flex;
  align-items: center;
  gap: 2px;
  white-space: nowrap;
}

.match-idx {
  font-size: 12px;
  color: #67c23a;
  margin-right: 4px;
}

/* ===== 搜索结果列表 ===== */
.search-results {
  max-width: 500px;
  max-height: 200px;
  overflow-y: auto;
  border: 1px solid var(--el-border-color-light, #e4e7ed);
  border-radius: 4px;
  margin-top: 4px;
  background: var(--el-bg-color, #fff);
}

.search-result-item {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 6px 12px;
  cursor: pointer;
  font-size: 13px;
  line-height: 1.5;
  border-bottom: 1px solid var(--el-border-color-lighter, #f0f0f0);
  transition: background 0.15s;
}

.search-result-item:last-child {
  border-bottom: none;
}

.search-result-item:hover {
  background: var(--el-fill-color-light, #f5f7fa);
}

.search-result-item.active {
  background: var(--el-color-primary-light-9, #ecf5ff);
}

.result-num {
  color: #909399;
  font-size: 11px;
  min-width: 20px;
  text-align: right;
  flex-shrink: 0;
}

.result-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 命中所在篇名：跨篇搜索时用来区分片段来自哪一篇 */
.result-doc {
  color: var(--el-color-primary, #409eff);
  margin-right: 6px;
  flex-shrink: 0;
}

.search-tip {
  padding: 6px 12px;
  font-size: 13px;
  color: #909399;
}

.result-text :deep(mark) {
  background: #fff176;
  color: #333;
  padding: 0 1px;
  border-radius: 1px;
}

/* ===== 主体 ===== */
.doc-body {
  flex: 1;
  display: flex;
  gap: 24px;
  min-height: 0;
  overflow: hidden;
  position: relative;
}

.doc-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.doc-content {
  flex: 1;
  min-width: 0;
  overflow-y: auto;
  font-size: 14px;
  line-height: 1.7;
  padding-right: 8px;
}

/* ===== 章节翻页条 ===== */
.chapter-nav {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 4px 0;
  border-top: 1px solid var(--el-border-color-lighter);
}

.chapter-nav-group {
  display: flex;
  align-items: center;
  flex-shrink: 0;
}

.chapter-nav-group :deep(.el-button) {
  font-size: 13px;
}

.chapter-current {
  flex: 1;
  min-width: 0;
  text-align: center;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.doc-content :deep(h1) { font-size: 22px; margin: 16px 0 8px; }
.doc-content :deep(h2) { font-size: 18px; margin: 14px 0 6px; }
.doc-content :deep(h3) { font-size: 15px; margin: 12px 0 4px; }
.doc-content :deep(p) { margin: 4px 0; }
.doc-content :deep(blockquote) { margin: 4px 0; padding: 0; border: none; }
.doc-content :deep(code) { background: #f0f0f0; padding: 2px 6px; border-radius: 3px; font-size: 13px; }
.doc-content :deep(pre) { background: #f5f5f5; padding: 12px; border-radius: 6px; overflow-x: auto; }
.doc-content :deep(pre code) { padding: 0; background: transparent; font-size: inherit; border-radius: 0; }

/* 示例代码块：顶部工具条 + 「试一试」按钮 */
.doc-content :deep(.doc-example) {
  margin: 8px 0;
  border: 1px solid var(--el-border-color-light, #e4e7ed);
  border-radius: 6px;
  overflow: hidden;
}
.doc-content :deep(.doc-example-bar) {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 2px 8px 2px 12px;
  background: var(--el-fill-color-light, #f5f7fa);
  border-bottom: 1px solid var(--el-border-color-lighter, #ebeef5);
}
.doc-content :deep(.doc-example-label) {
  font-size: 12px;
  color: var(--el-text-color-secondary, #909399);
}
.doc-content :deep(.doc-try-btn) {
  padding: 2px 10px;
  font-size: 12px;
  line-height: 20px;
  color: var(--el-color-primary, #409eff);
  background: transparent;
  border: 1px solid var(--el-color-primary-light-5, #a0cfff);
  border-radius: 4px;
  cursor: pointer;
  transition: background 0.15s, color 0.15s;
}
.doc-content :deep(.doc-try-btn:hover) {
  color: #fff;
  background: var(--el-color-primary, #409eff);
}
.doc-content :deep(.doc-example pre) {
  margin: 0;
  border-radius: 0;
}
.doc-content :deep(table) { border-collapse: collapse; margin: 8px 0; }
.doc-content :deep(th), .doc-content :deep(td) { border: 1px solid #ddd; padding: 6px 12px; text-align: left; }
.doc-content :deep(th) { background: #f5f5f5; }

/* ===== 左侧文档树 ===== */
.doc-tree {
  width: 200px;
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-right: 1px solid var(--el-border-color-light, #e4e7ed);
  padding-right: 12px;
}

.doc-tree-title {
  font-size: 14px;
  font-weight: 600;
  margin-bottom: 12px;
  color: #303133;
}

.doc-tree-scroll {
  flex: 1;
  overflow-y: auto;
}

.doc-tree-group + .doc-tree-group {
  margin-top: 12px;
}

.doc-tree-group-name {
  font-size: 12px;
  color: #909399;
  margin-bottom: 4px;
}

.doc-tree-item {
  font-size: 13px;
  color: #606266;
  padding: 4px 8px;
  border-radius: 3px;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  transition: color 0.15s, background 0.15s;
}

.doc-tree-item:hover {
  color: var(--el-color-primary, #409eff);
  background: var(--el-fill-color-light, #f5f7fa);
}

.doc-tree-item.active {
  color: var(--el-color-primary, #409eff);
  background: var(--el-color-primary-light-9, #ecf5ff);
  font-weight: 600;
}

/* ===== TOC 目录 ===== */
.toc-sidebar {
  width: 200px;
  flex-shrink: 0;
  overflow-y: auto;
  border-left: 1px solid var(--el-border-color-light, #e4e7ed);
  padding-left: 16px;
}

.toc-title {
  font-size: 14px;
  font-weight: 600;
  margin-bottom: 12px;
  color: #303133;
}

.toc-nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.toc-item {
  display: block;
  font-size: 13px;
  color: #606266;
  text-decoration: none;
  padding: 3px 0;
  cursor: pointer;
  transition: color 0.15s;
  border-radius: 2px;
}

.toc-item:hover {
  color: var(--el-color-primary, #409eff);
}

.toc-item.active {
  color: var(--el-color-primary, #409eff);
  background: var(--el-fill-color-light, #f5f7fa);
}

.toc-h1 { font-weight: 600; }
.toc-h2 { padding-left: 12px; }
.toc-h3 { padding-left: 24px; font-size: 12px; }

/* 抽屉页签：吸顶，长文档列表滚动时切换入口不会跟着滚走 */
.drawer-tabs {
  position: sticky;
  top: 0;
  z-index: 1;
  display: flex;
  gap: 6px;
  padding: 4px 0 8px;
  background: var(--el-bg-color, #fff);
}

.drawer-tab {
  flex: 1;
  padding: 7px 0;
  font-size: 13px;
  color: #606266;
  background: var(--el-fill-color-light, #f5f7fa);
  border: none;
  border-radius: 4px;
  cursor: pointer;
  -webkit-tap-highlight-color: transparent;
}

.drawer-tab.active {
  color: #fff;
  background: var(--el-color-primary);
}

/* 抽屉中的文档树 + 本页目录 */
.drawer-tree .doc-tree-item {
  font-size: 14px;
  padding: 6px 8px;
}

.toc-drawer-nav {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.toc-drawer-nav .toc-item {
  font-size: 14px;
  /* 留出左右内边距，当前章节高亮背景才不至于贴边 */
  padding: 6px 8px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

/* 抽屉里也保留层级缩进（与电脑端右栏一致） */
.toc-drawer-nav .toc-h2 { padding-left: 20px; }
.toc-drawer-nav .toc-h3 { padding-left: 32px; }

/* ===== 手机端目录浮动按钮 ===== */
.toc-fab {
  position: fixed;
  bottom: 80px;
  right: 20px;
  width: 44px;
  height: 44px;
  padding: 0;
  border: none;
  border-radius: 50%;
  background: var(--el-color-primary);
  color: #fff;
  display: flex;
  align-items: center;
  justify-content: center;
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.15);
  cursor: pointer;
  z-index: 100;
  transition: transform 0.2s, box-shadow 0.2s;
  -webkit-tap-highlight-color: transparent;
}

.toc-fab:active {
  transform: scale(0.92);
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.2);
}

.doc-loading {
  text-align: center;
  color: #909399;
  padding: 40px 0;
}

.doc-error {
  color: #f56c6c;
  padding: 20px;
}

/* ==================== 手机端适配 ==================== */
@media (max-width: 768px) {
  .doc-viewer {
    padding: 8px 12px;
  }

  .search-row {
    max-width: 100%;
  }

  .search-results {
    max-width: 100%;
    /* 手机屏矮，结果列表按屏高收敛，避免把正文挤没 */
    max-height: 40vh;
  }

  .doc-content {
    padding-right: 0;
    /* 滚到正文首尾时不再把滚动传递给外层容器（避免连带触发下拉刷新） */
    overscroll-behavior: contain;
  }

  .doc-content :deep(h1) { font-size: 18px; }
  .doc-content :deep(h2) { font-size: 16px; }
  .doc-content :deep(h3) { font-size: 14px; }
  .doc-content :deep(pre) { padding: 8px; font-size: 12px; }
  .doc-content :deep(table) { font-size: 12px; }
  .doc-content :deep(th), .doc-content :deep(td) { padding: 4px 8px; }

  .chapter-nav {
    gap: 8px;
    padding: 8px 2px 0;
  }

  /* 触屏下按钮点按区域抬高，避免只有文字高度难以点中 */
  .chapter-nav-group :deep(.el-button) {
    font-size: 12px;
    padding-left: 6px;
    padding-right: 6px;
    min-height: 32px;
  }

  .chapter-current {
    font-size: 11px;
  }
}
</style>

<style>
.dark .doc-content code { background: #2d2d2d; color: #e0e0e0; }
.dark .doc-content pre { background: #2d2d2d; color: #e0e0e0; }
.dark .doc-content pre code { background: transparent; }
.dark .doc-content .doc-example { border-color: #444; }
.dark .doc-content .doc-example-bar { background: #333; border-color: #444; }
.dark .doc-content .doc-example-label { color: #bbb; }
.dark .doc-content th, .dark .doc-content td { border-color: #444; }
.dark .doc-content th { background: #333; }
.dark .doc-content h1,
.dark .doc-content h2,
.dark .doc-content h3,
.dark .doc-content h4,
.dark .doc-content h5,
.dark .doc-content h6,
.dark .doc-content p,
.dark .doc-content li,
.dark .doc-content td { color: #e0e0e0; }

.dark .toc-sidebar { border-color: #444; }
.dark .toc-title { color: #e0e0e0; }
.dark .toc-item { color: #bbb; }

.dark .doc-tree { border-color: #444; }
.dark .doc-tree-title { color: #e0e0e0; }
.dark .doc-tree-item { color: #bbb; }
.dark .drawer-tab { color: #bbb; }

mark.search-highlight {
  background: #fff176;
  color: #333;
  padding: 1px 2px;
  border-radius: 2px;
}

.dark mark.search-highlight {
  background: #f9a825;
  color: #111;
}
</style>
