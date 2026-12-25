<template>
  <div class="doc-viewer" :class="{ 'is-flush': !publicMode }">
    <div class="doc-top">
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
        </div>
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
      <div v-if="!loading && !error && currentMtimeText" class="doc-meta">{{ currentMtimeText }}</div>
    </div>

    <div class="doc-body">
      <aside v-if="!isMobile" class="doc-tree" :class="{ 'is-collapsed': leftCollapsed }">
        <div class="pane-head">
          <button
            type="button"
            class="pane-toggle"
            :title="leftCollapsed ? '展开文档目录' : '收起文档目录'"
            :aria-label="leftCollapsed ? '展开文档目录' : '收起文档目录'"
            @click="togglePane('left')"
          >
            <ElIcon>
              <ArrowRight v-if="leftCollapsed" />
              <ArrowLeft v-else />
            </ElIcon>
          </button>
        </div>
        <div class="doc-tree-scroll" :inert="leftCollapsed">
          <div v-for="g in orderedDocGroups" :key="g.name" class="doc-tree-group">
            <button
              v-if="g.name !== ROOT_GROUP"
              type="button"
              class="doc-tree-group-head"
              :class="{ open: isGroupOpen(g.name) }"
              :aria-expanded="isGroupOpen(g.name)"
              @click="toggleGroup(g.name)"
            >
              <span class="doc-tree-group-name">{{ g.name }}</span>
              <ElIcon class="doc-group-caret" :class="{ open: isGroupOpen(g.name) }">
                <ArrowRight />
              </ElIcon>
            </button>
            <Transition
              name="doc-collapse"
              @enter="onCollapseEnter"
              @after-enter="onCollapseAfterEnter"
              @leave="onCollapseLeave"
              @after-leave="onCollapseAfterLeave"
            >
              <div
                v-if="g.name === ROOT_GROUP || isGroupOpen(g.name)"
                class="doc-tree-children"
                :class="{ 'is-root': g.name === ROOT_GROUP }"
              >
                <div
                  v-for="d in g.docs"
                  :key="d.path"
                  :class="['doc-tree-item', { active: d.path === currentPath }]"
                  :title="docTreeTitle(d)"
                  @click="selectDoc(d.path)"
                >
                  <span class="doc-tree-item-title">{{ docLabel(d) }}</span>
                  <span v-if="d.mtime" class="doc-tree-item-time">{{ formatMtime(d.mtime) }}</span>
                </div>
                <div
                  v-for="sg in g.subgroups"
                  :key="g.name + '/' + sg.name"
                  class="doc-tree-subgroup"
                >
                  <button
                    type="button"
                    class="doc-tree-group-head doc-tree-subgroup-head"
                    :class="{ open: isGroupOpen(g.name + '/' + sg.name) }"
                    :aria-expanded="isGroupOpen(g.name + '/' + sg.name)"
                    @click="toggleGroup(g.name + '/' + sg.name)"
                  >
                    <span class="doc-tree-group-name">{{ sg.name }}</span>
                    <ElIcon
                      class="doc-group-caret"
                      :class="{ open: isGroupOpen(g.name + '/' + sg.name) }"
                    >
                      <ArrowRight />
                    </ElIcon>
                  </button>
                  <Transition
                    name="doc-collapse"
                    @enter="onCollapseEnter"
                    @after-enter="onCollapseAfterEnter"
                    @leave="onCollapseLeave"
                    @after-leave="onCollapseAfterLeave"
                  >
                    <div
                      v-if="isGroupOpen(g.name + '/' + sg.name)"
                      class="doc-tree-children"
                    >
                      <div
                        v-for="d in sg.docs"
                        :key="d.path"
                        :class="['doc-tree-item', { active: d.path === currentPath }]"
                        :title="docTreeTitle(d)"
                        @click="selectDoc(d.path)"
                      >
                        <span class="doc-tree-item-title">{{ docLabel(d) }}</span>
                        <span v-if="d.mtime" class="doc-tree-item-time">{{ formatMtime(d.mtime) }}</span>
                      </div>
                    </div>
                  </Transition>
                </div>
              </div>
            </Transition>
          </div>
        </div>
      </aside>
      <div class="doc-main">
        <div v-if="error" class="doc-error">{{ error }}</div>
        <div v-if="loading" class="doc-loading-page">
          <ElIcon class="doc-loading-icon"><Loading /></ElIcon>
          <span>加载文档中...</span>
        </div>
        <div
          v-else
          ref="contentRef"
          class="doc-content"
          v-html="displayHtml"
          @scroll.passive="onContentScroll"
          @click="onContentClick"
        ></div>
        <div v-if="!loading" class="chapter-nav">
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
      <aside v-if="!isMobile" class="toc-sidebar" :class="{ 'is-collapsed': rightCollapsed }">
        <div class="pane-head pane-head-right">
          <button
            type="button"
            class="pane-toggle"
            :title="rightCollapsed ? '展开目录' : '收起目录'"
            :aria-label="rightCollapsed ? '展开目录' : '收起目录'"
            @click="togglePane('right')"
          >
            <ElIcon>
              <ArrowLeft v-if="rightCollapsed" />
              <ArrowRight v-else />
            </ElIcon>
          </button>
        </div>
        <div class="toc-inner" :inert="rightCollapsed">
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
        </div>
      </aside>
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
          <div v-for="g in orderedDocGroups" :key="g.name" class="doc-tree-group">
            <button
              v-if="g.name !== ROOT_GROUP"
              type="button"
              class="doc-tree-group-head"
              :class="{ open: isGroupOpen(g.name) }"
              :aria-expanded="isGroupOpen(g.name)"
              @click="toggleGroup(g.name)"
            >
              <span class="doc-tree-group-name">{{ g.name }}</span>
              <ElIcon class="doc-group-caret" :class="{ open: isGroupOpen(g.name) }">
                <ArrowRight />
              </ElIcon>
            </button>
            <Transition
              name="doc-collapse"
              @enter="onCollapseEnter"
              @after-enter="onCollapseAfterEnter"
              @leave="onCollapseLeave"
              @after-leave="onCollapseAfterLeave"
            >
              <div
                v-if="g.name === ROOT_GROUP || isGroupOpen(g.name)"
                class="doc-tree-children"
                :class="{ 'is-root': g.name === ROOT_GROUP }"
              >
                <div
                  v-for="d in g.docs"
                  :key="d.path"
                  :class="['doc-tree-item', { active: d.path === currentPath }]"
                  @click="onDrawerDocSelect(d.path)"
                >
                  <span class="doc-tree-item-title">{{ docLabel(d) }}</span>
                  <span v-if="d.mtime" class="doc-tree-item-time">{{ formatMtime(d.mtime) }}</span>
                </div>
                <div
                  v-for="sg in g.subgroups"
                  :key="g.name + '/' + sg.name"
                  class="doc-tree-subgroup"
                >
                  <button
                    type="button"
                    class="doc-tree-group-head doc-tree-subgroup-head"
                    :class="{ open: isGroupOpen(g.name + '/' + sg.name) }"
                    :aria-expanded="isGroupOpen(g.name + '/' + sg.name)"
                    @click="toggleGroup(g.name + '/' + sg.name)"
                  >
                    <span class="doc-tree-group-name">{{ sg.name }}</span>
                    <ElIcon
                      class="doc-group-caret"
                      :class="{ open: isGroupOpen(g.name + '/' + sg.name) }"
                    >
                      <ArrowRight />
                    </ElIcon>
                  </button>
                  <Transition
                    name="doc-collapse"
                    @enter="onCollapseEnter"
                    @after-enter="onCollapseAfterEnter"
                    @leave="onCollapseLeave"
                    @after-leave="onCollapseAfterLeave"
                  >
                    <div
                      v-if="isGroupOpen(g.name + '/' + sg.name)"
                      class="doc-tree-children"
                    >
                      <div
                        v-for="d in sg.docs"
                        :key="d.path"
                        :class="['doc-tree-item', { active: d.path === currentPath }]"
                        @click="onDrawerDocSelect(d.path)"
                      >
                        <span class="doc-tree-item-title">{{ docLabel(d) }}</span>
                        <span v-if="d.mtime" class="doc-tree-item-time">{{ formatMtime(d.mtime) }}</span>
                      </div>
                    </div>
                  </Transition>
                </div>
              </div>
            </Transition>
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
  </div>
</template>

<script setup>
import { ref, computed, nextTick, onMounted, onBeforeUnmount, watch, inject, reactive } from 'vue'
import {
  Search,
  ArrowUp,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  Top,
  List,
  Loading,
} from '@element-plus/icons-vue'
import { useMobile } from '@/composables/useMobile.js'
import {
  getCachedDoc,
  setCachedDoc,
  getCachedDocList,
  setCachedDocList,
  clearDocCache,
} from '@/docCache.js'
import { setTempDicSource } from '@/tempDic.js'
import { apiPost } from '@/api.js'
import dicHighlight from '@/dicHighlight.json'

// 文档接口由面板词库（pkg/管理面板/WS/main.n）通过 WebSocket 提供，返回 JSON。
async function docApi(action, params = {}) {
  return apiPost({ type: `doc_${action}`, data: params }, { noRetry: true })
}

const navigate = inject('navigate', null)

// 公开文档模式（/docs）：不显示「试一试」，避免未登录时跳到需要认证的临时测试词库。
// lib：单库文档模式（库管理「查看文档」打开的 doc-lib:<库名> 标签），只列该库的文档。
const props = defineProps({
  publicMode: { type: Boolean, default: false },
  lib: { type: String, default: '' },
})

const libScope = computed(() => (props.lib || '').trim())

// 左右两栏默认展开，可以各自收起到本侧边缘（收成一个细条 + 展开按钮）。
// 折叠状态是纯布局偏好，按浏览器记一份，不跟具体文档走。
const PANE_STATE_KEY = 'nebula_doc_panes'

function readPaneState() {
  try {
    const raw = localStorage.getItem(PANE_STATE_KEY)
    const state = raw ? JSON.parse(raw) : null
    return state && typeof state === 'object' ? state : {}
  } catch {
    return {}
  }
}

const savedPanes = readPaneState()
const leftCollapsed = ref(savedPanes.left === true)
const rightCollapsed = ref(savedPanes.right === true)

function togglePane(side) {
  if (side === 'left') leftCollapsed.value = !leftCollapsed.value
  else rightCollapsed.value = !rightCollapsed.value
}

watch([leftCollapsed, rightCollapsed], () => {
  try {
    localStorage.setItem(
      PANE_STATE_KEY,
      JSON.stringify({ left: leftCollapsed.value, right: rightCollapsed.value })
    )
  } catch {
    // 隐私模式 / 配额满时忽略
  }
})

const docHtml = ref('')
const loading = ref(true)
const error = ref('')
const searchText = ref('')
const searchFocused = ref(false)
const contentRef = ref(null)

const hits = ref([])
const searching = ref(false)
const matchCount = computed(() => hits.value.length)
const currentMatchIdx = ref(0)
let searchTimer = null
let pendingJump = null
let pendingAnchor = null

const { isMobile } = useMobile()
const tocDrawerVisible = ref(false)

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

// 按标题文本定位，用于正文里的 #锚点（Markdown 标题没有生成 id）。
function scrollToAnchor(anchor) {
  if (!anchor) return
  let text = anchor
  try {
    text = decodeURIComponent(anchor)
  } catch {
    /* 保留原文 */
  }
  const norm = (s) => s.replace(/\s+/g, '').toLowerCase()
  const target = [
    ...(contentRef.value?.querySelectorAll?.('h1, h2, h3') || []),
  ].find((el) => norm(el.textContent) === norm(text))
  if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' })
}

// 把正文里的相对链接按当前文档所在目录解析成文档根下的路径。
function resolveDocPath(href) {
  let raw = href
  try {
    raw = decodeURIComponent(href)
  } catch {
    /* 保留原文 */
  }
  const parts = raw.startsWith('/') ? [] : (currentPath.value || '').split('/').slice(0, -1)
  for (const part of raw.split('/')) {
    if (!part || part === '.') continue
    if (part === '..') parts.pop()
    else parts.push(part)
  }
  return parts.join('/')
}

// ================= 代码块高亮（```n） =================
// 文档正文由引擎的 $MD转HTML$ 生成，```n 代码块只有 <pre><code class="language-n">；
// 这里按编辑器同一份高亮配置（dicHighlight.json）的词库分词规则做轻量着色，
// 颜色取当前主题的 token 前景色，切换明暗时随 displayHtml 一起重算。
const isDarkMode = inject('isDarkMode', null)

const TOKEN_COLORS = (() => {
  const pick = (theme) => {
    const map = {}
    for (const rule of theme?.['规则'] || []) {
      if (rule && rule['标记'] && rule['前景色']) map[rule['标记']] = rule['前景色']
    }
    return map
  }
  return { light: pick(dicHighlight['亮色主题']), dark: pick(dicHighlight['暗色主题']) }
})()

// 行首规则：框头声明 / 流程控制 / 赋值，按 Monarch 的先后顺序优先着色
// 分组数组按捕获组 1..N 依次对应（下标 0 就是第 1 个捕获组），空串表示不着色
const CODE_LINE_RULES = [
  [
    /^(\s*)(\[)(函数|公开函数|广播函数|装饰器|JSON|公开JSON|内部|继承|静态|属性|接口|实现|枚举|测试|能力|[fFgGlL])(:*)([^\]\n]*)(\])(\s*)([^\s\n]*)/gm,
    ['', '声明标签', '声明标签', '', '类型名', '声明标签', '', '函数名'],
  ],
  [/^(\s*)(let|var|const)(?=\s)/gm, ['', '声明标签']],
  [/^(\s*)(如果:|如果是:|否则如果:|匹配:|循环:|条件循环:|遍历:|try=|finally:|事务:|提交:|#:)/gm, ['', '流程控制']],
  [/^(\s*)(否则|如果尾|结束|返回|>跳过|>中断|>终止循环|>终止遍历)(?=\s|$)/gm, ['', '流程控制']],
  [/^(\s*)(广播)(?=\s)/gm, ['', '流程控制']],
  [/^(\s*)([^\s:\[\]{}%"'=]+)(=)([?@]?[^:=\s]*)(:|(?=\s|$))/gm, ['', '变量', '运算符', '类型名', '运算符']],
  [/^(\s*)([^\s:\[\]{}%"']+)(\+::|\+:|::|\*:|-:|\/:|:)/gm, ['', '变量', '运算符']],
]

const CODE_INLINE_RULES = [
  [/%[^%\n]+%/g, '变量'],
  [/#[A-Za-z0-9_\u4e00-\u9fff]+#/g, '常量'],
  [/@[A-Za-z0-9_\u4e00-\u9fff]+/g, '结构名'],
  [/\\[rnt\\$"']/g, '转义'],
  [/\b(?:true|false|null)\b/g, '常量'],
  [/\b\d+(?:\.\d+)?\b/g, '数字'],
  [/(==|!=|>=|<=|~=|=>|:=|\|\||&&|<<|>>|[&|!<>+\-*/^?])/g, '运算符'],
]

// 代码块里的正文是转义过的 HTML 文本，先还原再分词，输出时统一重新转义
function unescapeCodeHtml(s) {
  return s
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, '&')
}

function escapeCodeHtml(s) {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

function eachMatch(re, text, fn) {
  re.lastIndex = 0
  let m
  while ((m = re.exec(text)) !== null) {
    if (!m[0]) {
      re.lastIndex++
      continue
    }
    if (fn(m) === false) break
  }
}

function highlightNebulaCode(codeHtml, colors) {
  const text = unescapeCodeHtml(codeHtml)
  const cls = new Array(text.length).fill('')
  const paint = (start, end, name) => {
    if (!name) return
    for (let i = Math.max(0, start); i < Math.min(end, text.length); i++) {
      if (!cls[i]) cls[i] = name
    }
  }
  const paintGroups = (m, groups) => {
    let cursor = 0
    for (let g = 1; g <= groups.length; g++) {
      const val = m[g]
      if (!val) continue
      const at = m[0].indexOf(val, cursor)
      if (at < 0) continue
      cursor = at + val.length
      paint(m.index + at, m.index + cursor, groups[g - 1])
    }
  }
  const scan = (re, groups) => eachMatch(re, text, (m) => {
    if (typeof groups === 'string') paint(m.index, m.index + m[0].length, groups)
    else paintGroups(m, groups)
  })

  // 注释 / 多行文本块优先占用，后面的规则不再覆盖
  scan(/\/\*[\s\S]*?\*\//g, '注释')
  for (let idx = text.indexOf('//'); idx >= 0; idx = text.indexOf('//', idx + 2)) {
    if (text[idx - 1] === ':') continue
    let end = text.indexOf('\n', idx)
    if (end < 0) end = text.length
    paint(idx, end, '注释')
    idx = end
  }
  for (const [re, name] of [
    [/"""[\s\S]*?"""/g, '字符串'],
    [/'''[\s\S]*?'''/g, '字符串'],
    [/>>>[\s\S]*?<<</g, '字符串'],
  ]) {
    scan(re, name)
  }

  // $调用 参数...$：调用的名字与结束符着色为函数名，内部再按实参规则细分
  const paintCallInner = (from, to) => {
    for (const [re, name] of [
      [/"[^"\n]*"/g, '字符串'],
      [/'[^'\n]*'/g, '字符串'],
      [/%[^%\n]+%/g, '变量'],
      [/#[A-Za-z0-9_\u4e00-\u9fff]+#/g, '常量'],
      [/\b(?:true|false|null)\b/g, '常量'],
      [/\b\d+(?:\.\d+)?\b/g, '数字'],
      [/(==|!=|>=|<=|~=|=>|:=|\|\||&&|<<|>>|[&|!<>+\-*/^?])/g, '运算符'],
    ]) {
      eachMatch(re, text, (m) => {
        if (m.index < from || m.index + m[0].length > to) return
        paint(m.index, m.index + m[0].length, name)
      })
    }
    for (let i = from; i < to; i++) {
      if (!cls[i] && !/\s/.test(text[i])) cls[i] = '参数'
    }
  }
  const callRe = /\$[@!]?[^\s$%\n]+/g
  eachMatch(callRe, text, (m) => {
    if (text[m.index - 1] === '\\' || cls[m.index]) return
    const openEnd = m.index + m[0].length
    const close = text.indexOf('$', openEnd)
    if (close < 0) return false
    paint(m.index, openEnd, '函数名')
    paint(close, close + 1, '函数名')
    paintCallInner(openEnd, close)
    callRe.lastIndex = close + 1
  })

  // 顶层字符串先占位，避免引号里的 %变量% 被误认
  scan(/"[^"\n]*"/g, '字符串')
  scan(/'[^'\n]*'/g, '字符串')
  for (const [re, groups] of CODE_LINE_RULES) scan(re, groups)
  for (const [re, name] of CODE_INLINE_RULES) scan(re, name)

  let out = ''
  let i = 0
  while (i < text.length) {
    const name = cls[i]
    let j = i + 1
    while (j < text.length && cls[j] === name) j++
    const piece = escapeCodeHtml(text.slice(i, j))
    const color = name && colors[name]
    out += color ? `<span style="color:${color}">${piece}</span>` : piece
    i = j
  }
  return out
}

function codeBlockColors() {
  const dark = isDarkMode
    ? !!isDarkMode.value
    : document.documentElement.classList.contains('dark')
  return dark ? TOKEN_COLORS.dark : TOKEN_COLORS.light
}

function highlightCodeBlocks(html) {
  if (!html.includes('language-n')) return html
  const colors = codeBlockColors()
  return html.replace(
    /(<code[^>]*\blanguage-n\b[^>]*>)([\s\S]*?)(<\/code>)/g,
    (all, open, code, close) => open + highlightNebulaCode(code, colors) + close
  )
}

const displayHtml = computed(() => {
  if (!docHtml.value) return ''
  const kw = searchText.value.trim()
  const colored = highlightCodeBlocks(docHtml.value)
  const html = kw ? highlightText(colored, kw) : colored
  return wrapTables(decorateExamples(html))
})

// 表格外包一层横向滚动容器。函数表 5 列，窄窗格里浏览器会把「返回类型」
// 这类短列压成一字一行，包起来后整表可以左右滚动，而不是一直往窄里挤。
function wrapTables(html) {
  if (!html.includes('<table')) return html
  const open = (all, attrs) => `<div class="doc-table-scroll"><table${attrs || ''}>`
  return html.replace(/<table(\s[^>]*)?>/gi, open).replace(/<\/table>/gi, '</table></div>')
}

// 把示例代码放进临时测试词库（仅内存，不落盘）。
function decorateExamples(html) {
  if (props.publicMode) return html
  return html.replace(/<pre(\s[^>]*)?>([\s\S]*?)<\/pre>/gi, (all, attrs, inner) => {
    const text = inner.replace(/<[^>]+>/g, '')
    if (!isRunnableExample(text)) return all
    return (
      '<div class="doc-example">' +
      '<div class="doc-example-bar"><span class="doc-example-label">示例</span>' +
      '<button type="button" class="doc-try-btn" title="在临时词库中打开（仅内存，不写本地文件）">试一试</button></div>' +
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
  return /^\s*(如果|如果是|否则如果|匹配|循环|遍历|条件循环|try|JSON):/m.test(t)
}

function onContentClick(e) {
  const el = e.target && e.target.closest ? e.target : null
  if (!el) return

  const btn = el.closest('.doc-try-btn')
  if (btn) {
    const wrap = btn.closest('.doc-example')
    const codeEl = wrap && wrap.querySelector('pre code, pre')
    const code = codeEl ? codeEl.textContent : ''
    if (!code.trim()) return
    const tempId = setTempDicSource(code)
    if (navigate) {
      navigate(tempId)
    } else {
      ElMessage.warning('无法打开临时词库')
    }
    return
  }

  // 正文链接：站外链接新窗口打开，文档间的相对链接在查看器内跳转。
  const link = el.closest('a')
  if (!link) return
  const href = (link.getAttribute('href') || '').trim()
  if (!href) return
  if (/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(href)) {
    e.preventDefault()
    window.open(href, '_blank', 'noopener')
    return
  }
  const hashIdx = href.indexOf('#')
  const rawPath = hashIdx >= 0 ? href.slice(0, hashIdx) : href
  const anchor = hashIdx >= 0 ? href.slice(hashIdx + 1) : ''
  if (!rawPath) {
    e.preventDefault()
    scrollToAnchor(anchor)
    return
  }
  const path = resolveDocPath(rawPath)
  if (!/\.md$/i.test(path)) return
  e.preventDefault()
  if (path === currentPath.value) {
    scrollToAnchor(anchor)
  } else {
    pendingAnchor = anchor
    loadDoc(path)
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
    // 单库标签页只搜这个库的文档，避免命中别处却跳不过去。
    const data = await docApi('search', libScope.value ? { q: keyword, lib: libScope.value } : { q: keyword })
    if (searchText.value.trim() !== keyword) return
    hits.value = data.hits || []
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

// ================= 内容变化时重建标题定位 =================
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

const docList = ref([])
const currentPath = ref('')
const currentTitle = ref('')
const currentGroup = ref('')
const currentMtime = ref(0)

// Unix 秒 → 本地日期时间（与面板其余时间显示保持一致）
function formatMtime(ts) {
  if (!ts) return ''
  const d = new Date(ts * 1000)
  if (Number.isNaN(d.getTime())) return ''
  const p = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

const currentMtimeText = computed(() => {
  const text = formatMtime(currentMtime.value)
  return text ? `修改时间：${text}` : ''
})

// 分组名可以带一层子分组（扩展库/<库名>）：一级渲染分组标题，二级渲染库折叠栏。
const docGroups = computed(() => {
  const groups = []
  const index = new Map()
  for (const d of docList.value) {
    const full = d.group || '其他'
    const slash = full.indexOf('/')
    const topName = slash >= 0 ? full.slice(0, slash) : full
    const subName = slash >= 0 ? full.slice(slash + 1) : ''
    let i = index.get(topName)
    if (i === undefined) {
      i = groups.length
      index.set(topName, i)
      groups.push({ name: topName, docs: [], subgroups: [], subIndex: new Map() })
    }
    const g = groups[i]
    if (!subName) {
      g.docs.push(d)
      continue
    }
    let j = g.subIndex.get(subName)
    if (j === undefined) {
      j = g.subgroups.length
      g.subIndex.set(subName, j)
      g.subgroups.push({ name: subName, docs: [] })
    }
    g.subgroups[j].docs.push(d)
  }
  // 子分组按名称排序，保证跨平台稳定（目录条目顺序在不同文件系统下不一致）。
  // 渲染顺序仍是直属文档在前、子分组在后，与既有「扩展库 → 库名」的层级保持一致。
  return groups.map((g) => ({
    name: g.name,
    docs: g.docs,
    subgroups: g.subgroups.slice().sort((a, b) => a.name.localeCompare(b.name, 'zh')),
  }))
})

// ===== 左侧「文档」分组折叠 =====
// 根目录文档没有分组标题，排在列表最前（《基础语法》作为入门首篇）；其余分组默认只展开当前文档所在那个。
const ROOT_GROUP = '文档'
const groupOpen = reactive({})
let autoOpenedGroup = ''

// 阅读状态持久化：文档页在面板里是动态 import，切走再回来会重新 mount。
// 折叠状态和当前文档只放内存的话，每次打开都得重新找。
// 公开文档页 / 面板文档页 / 每个库的文档标签各存一份，避免阅读进度互相串。
const viewStateKey = computed(() => {
  if (props.publicMode) return 'nebula_doc_view_state_public'
  if (libScope.value) return 'nebula_doc_view_state_lib_' + libScope.value
  return 'nebula_doc_view_state'
})

function readViewState() {
  try {
    const raw = localStorage.getItem(viewStateKey.value)
    if (!raw) return null
    const state = JSON.parse(raw)
    return state && typeof state === 'object' ? state : null
  } catch {
    return null
  }
}

function saveViewState() {
  try {
    const open = {}
    for (const key of Object.keys(groupOpen)) open[key] = !!groupOpen[key]
    localStorage.setItem(
      viewStateKey.value,
      JSON.stringify({ path: currentPath.value, open })
    )
  } catch {
    // 隐私模式 / 配额满时静默跳过，不影响阅读
  }
}

watch(currentPath, saveViewState)
watch(groupOpen, saveViewState, { deep: true })

// 根目录文档（首篇《基础语法》）排在「函数」等分组之前，其余分组保持文档列表里的原始顺序
const orderedDocGroups = computed(() => {
  const rest = docGroups.value.filter((g) => g.name !== ROOT_GROUP)
  const root = docGroups.value.filter((g) => g.name === ROOT_GROUP)
  return [...root, ...rest]
})

const activeDocGroup = computed(() => {
  const item = docList.value.find((d) => d.path === currentPath.value)
  return item?.group || currentGroup.value || ''
})

function isGroupOpen(name) {
  // 走响应式对象自己的 hasOwnProperty 才能收集依赖：
  // 用 Object.prototype.hasOwnProperty.call 新增分组键时不会触发模板重渲染（表现为点了展不开）。
  if (groupOpen.hasOwnProperty(name)) return groupOpen[name]
  if (name === activeDocGroup.value) return true
  // 一级分组：当前文档在它的某个子分组里时默认展开。
  return !!activeDocGroup.value && activeDocGroup.value.startsWith(name + '/')
}

function toggleGroup(name) {
  groupOpen[name] = !isGroupOpen(name)
  if (autoOpenedGroup === name) autoOpenedGroup = ''
}

// 折叠/展开：先固定到实际高度再过渡到目标高度，配合弹簧曲线做出回弹感
function onCollapseEnter(el) {
  el.style.height = '0px'
  el.style.overflow = 'hidden'
  el.getBoundingClientRect()
  el.style.transition = 'height 0.34s cubic-bezier(0.34, 1.56, 0.64, 1)'
  el.style.height = el.scrollHeight + 'px'
}

function onCollapseAfterEnter(el) {
  el.style.height = ''
  el.style.overflow = ''
  el.style.transition = ''
}

function onCollapseLeave(el) {
  el.style.height = el.scrollHeight + 'px'
  el.style.overflow = 'hidden'
  el.getBoundingClientRect()
  el.style.transition = 'height 0.28s cubic-bezier(0.58, -0.28, 0.28, 1.15)'
  el.style.height = '0px'
}

function onCollapseAfterLeave(el) {
  el.style.height = ''
  el.style.overflow = ''
  el.style.transition = ''
}

// 自动展开当前文档所在的分组链（扩展库 → 库名），并收起上一次自动展开的那个。
watch(activeDocGroup, (name) => {
  if (!name) return
  const chain = []
  const parts = name.split('/')
  for (let i = 1; i <= parts.length; i++) chain.push(parts.slice(0, i).join('/'))
  if (autoOpenedGroup && autoOpenedGroup !== name && !chain.includes(autoOpenedGroup)) {
    delete groupOpen[autoOpenedGroup]
  }
  for (const key of chain) groupOpen[key] = true
  autoOpenedGroup = name
})

// 文档树条目显示名：优先用正文一级标题，缺失时回退到资源路径末段（去掉序号前缀与 .md）
function docLabel(d) {
  if (d.title) return d.title
  const name = (d.path || '').split('/').pop() || d.path
  return name.replace(/\.md$/, '').replace(/^\d+[-.]/, '')
}

// 文档树条目悬停提示：标题 + 该文档自己的修改时间
function docTreeTitle(d) {
  const time = formatMtime(d.mtime)
  const name = docLabel(d)
  return time ? `${name}\n修改时间：${time}` : name
}

// 当前文档刷新后同步目录条目的修改时间
function updateDocMtime(path, mtime) {
  if (!path || !mtime) return
  const item = docList.value.find((d) => d.path === path)
  if (item) item.mtime = mtime
  const key = libScope.value ? 'lib:' + libScope.value : ''
  const cached = getCachedDocList(key)
  const cachedItem = cached?.find?.((d) => d.path === path)
  if (cachedItem) cachedItem.mtime = mtime
}

// 单库模式下只去掉「扩展库 → 库名」这层仓库前缀，不把目录平铺：
// 子目录（函数/、面板事件/ …）按目录名作为折叠分组，根目录文档归到根组「文档」。
function scopeDocList(list) {
  if (!libScope.value) return list
  return list.map((d) => {
    const parts = (d.path || '').split('/')
    // 扩展库/<库>/<子目录>/<文件>.md → <子目录>；扩展库/<库>/<文件>.md → 根组
    const group = parts.length >= 4 ? parts[2] : ROOT_GROUP
    return { ...d, group }
  })
}

async function fetchDocList(force = false) {
  const key = libScope.value ? 'lib:' + libScope.value : ''
  if (!force && getCachedDocList(key) !== null) {
    docList.value = scopeDocList(getCachedDocList(key))
    return
  }
  try {
    const data = await docApi('list', libScope.value ? { lib: libScope.value } : {})
    const list = data.list || []
    setCachedDocList(list, key)
    docList.value = scopeDocList(list)
  } catch (e) {
    ElMessage.error('加载文档目录失败: ' + e.message)
  }
}

// pendingJump 有值时定位到该条命中，否则回到篇首。
function applyDoc(entry) {
  currentPath.value = entry.path || ''
  currentTitle.value = entry.title || ''
  // 单库标签页里分组取子目录名（函数 / 面板事件 …），根目录文档归根组。
  currentGroup.value = entry.group || (libScope.value ? ROOT_GROUP : '')
  currentMtime.value = Number(entry.mtime) || 0
  updateDocMtime(currentPath.value, currentMtime.value)
  docHtml.value = entry.html
  loading.value = false
  const jump = pendingJump
  const anchor = pendingAnchor
  pendingJump = null
  pendingAnchor = null
  nextTick(() => {
    if (jump === null) {
      if (contentRef.value) contentRef.value.scrollTop = 0
      if (anchor) scrollToAnchor(anchor)
    } else {
      scrollToMark(jump)
    }
    refreshSpans()
  })
}

// 文档请求序号：快速连点 / 后台刷新时只认最后一次请求，避免旧结果覆盖新文档。
let docReqSeq = 0

async function loadDoc(doc = '') {
  const seq = ++docReqSeq
  const cached = getCachedDoc(doc)
  if (cached) {
    error.value = ''
    applyDoc(cached)
    // 缓存命中也要回源校验：文档可能已在编辑器里改过，不能一直显示旧正文。
    refreshCurrentDoc()
    return
  }
  // 先把正文切成加载页：点哪篇就立即打开哪篇的加载态，不等旧正文停留。
  loading.value = true
  error.value = ''
  docHtml.value = ''
  try {
    const data = await docApi('get', { doc })
    if (seq !== docReqSeq) return
    const entry = {
      html: data.content || '',
      path: data.path || '',
      title: data.title || '',
      group: data.group || '',
      mtime: Number(data.mtime) || 0,
    }
    setCachedDoc(doc, entry)
    if (!doc && entry.path) setCachedDoc(entry.path, entry)
    applyDoc(entry)
  } catch (e) {
    if (seq !== docReqSeq) return
    error.value = '加载文档失败: ' + e.message
  } finally {
    if (seq === docReqSeq) loading.value = false
  }
}

function selectDoc(path) {
  if (!path || path === currentPath.value) return
  loadDoc(path)
}

// 文档变更检测：只盯当前正在阅读的这篇（服务端按 mtime+size 指纹算 rev），
// 每 5 秒查询一次，变化时清缓存并原地刷新。
let watchTimer = null
let watchRev = ''
let watchPrimed = false
let refreshing = false

async function refreshCurrentDoc() {
  const seq = ++docReqSeq
  const path = currentPath.value
  const top = contentRef.value ? contentRef.value.scrollTop : 0
  refreshing = true
  try {
    const data = await docApi('get', { doc: path })
    if (seq !== docReqSeq) return
    const entry = {
      html: data.content || '',
      path: data.path || '',
      title: data.title || '',
      group: data.group || '',
      mtime: Number(data.mtime) || 0,
    }
    setCachedDoc(path, entry)
    if (!path && entry.path) setCachedDoc(entry.path, entry)
    currentPath.value = entry.path || ''
    currentTitle.value = entry.title || ''
    currentGroup.value = entry.group || (libScope.value ? ROOT_GROUP : '')
    currentMtime.value = entry.mtime
    updateDocMtime(currentPath.value, currentMtime.value)
    error.value = ''
    docHtml.value = entry.html
    loading.value = false
    nextTick(() => {
      if (contentRef.value) contentRef.value.scrollTop = top
      refreshSpans()
    })
  } catch (e) {
    /* 刷新失败保留旧内容，等下一轮 */
  } finally {
    refreshing = false
  }
}

async function checkDocChanges() {
  if (document.hidden || loading.value || refreshing) return
  const doc = currentPath.value
  if (!doc) return
  try {
    const data = await docApi('watch', { rev: watchRev, doc })
    if (!watchPrimed) {
      watchPrimed = true
      watchRev = data.rev || ''
      return
    }
    if (data.rev && data.rev !== watchRev) {
      watchRev = data.rev
      clearDocCache()
      await refreshCurrentDoc()
    }
  } catch (e) {
    /* 网络抖动忽略，等下一轮 */
  }
}

// 切换文档后重新建立 rev 基线，避免拿上一篇的 rev 误判当前篇变化。
watch(currentPath, () => {
  watchPrimed = false
  watchRev = ''
})

// 单库标签页共用同一个 DocViewer 实例（切换标签只换 props），
// 因此首屏与切库都走这里：重置阅读状态 → 拉该库目录 → 打开上次读的那篇或第一篇。
async function initViewer() {
  const saved = readViewState()
  const savedOpen = saved && saved.open && typeof saved.open === 'object' ? saved.open : {}
  let savedPath = saved && typeof saved.path === 'string' ? saved.path : ''
  await fetchDocList()
  if (libScope.value) {
    // 保存的路径不属于这个库（或库刚下载、文档改了名）时回到第一篇。
    if (!docList.value.some((d) => d.path === savedPath)) {
      savedPath = docList.value[0]?.path || ''
    }
    if (!docList.value.length) {
      loading.value = false
      error.value = `「${libScope.value}」还没有文档`
      return
    }
  }
  await loadDoc(savedPath)
  // 目录加载完会按当前文档自动展开分组链，这里把上次手选的折叠状态盖回去。
  // 等一拍再写，确保上面那次自动展开的 watch 已经跑完。
  await nextTick()
  for (const key of Object.keys(savedOpen)) {
    if (typeof savedOpen[key] === 'boolean') groupOpen[key] = savedOpen[key]
  }
  autoOpenedGroup = activeDocGroup.value
}

onMounted(async () => {
  await initViewer()
  checkDocChanges()
  watchTimer = setInterval(checkDocChanges, 5000)
})

// 从普通文档页切到某个库的文档标签（或反过来）：先清场，再按新范围重新加载。
watch(libScope, async () => {
  docHtml.value = ''
  currentPath.value = ''
  currentTitle.value = ''
  currentGroup.value = ''
  currentMtime.value = 0
  hits.value = []
  searchText.value = ''
  error.value = ''
  loading.value = true
  watchPrimed = false
  watchRev = ''
  await initViewer()
})

onBeforeUnmount(() => {
  if (watchTimer) {
    clearInterval(watchTimer)
    watchTimer = null
  }
})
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

/* 面板内查看文档：贴边铺满，去掉页面四周留白 */
.doc-viewer.is-flush {
  padding: 0;
}

.doc-top {
  flex-shrink: 0;
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}

.search-bar {
  flex: 1;
  min-width: 0;
}

.doc-meta {
  flex-shrink: 0;
  padding-top: 7px;
  font-size: 12px;
  line-height: 18px;
  color: var(--el-text-color-secondary, #909399);
  white-space: nowrap;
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
  overflow: auto;
  font-size: 14px;
  line-height: 1.7;
  padding-right: 8px;
}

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
.doc-content :deep(.doc-table-scroll) { max-width: 100%; overflow-x: auto; margin: 8px 0; }
.doc-content :deep(table) { border-collapse: collapse; margin: 8px 0; }
.doc-content :deep(.doc-table-scroll table) { margin: 0; }
/* 中文默认可以在任意两字之间断行，窄窗格里「返回类型」会被压成一字一行；
   keep-all 只在逗号、括号这些标点处断，实在放不下再用 break-word 兜底。 */
.doc-content :deep(th), .doc-content :deep(td) {
  border: 1px solid #ddd;
  padding: 6px 12px;
  text-align: left;
  word-break: keep-all;
  overflow-wrap: break-word;
}
.doc-content :deep(th) { background: #f5f5f5; }

.doc-tree {
  position: relative;
  box-sizing: border-box;
  width: 200px;
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-right: 1px solid var(--el-border-color-light, #e4e7ed);
  padding-right: 12px;
  transition:
    width 0.18s ease,
    padding 0.18s ease;
}

/* 向左收起：只剩一条细栏，展开按钮贴在栏里 */
.doc-tree.is-collapsed {
  width: 26px;
  padding-right: 0;
}

.doc-tree.is-collapsed .doc-tree-scroll,
.toc-sidebar.is-collapsed .toc-inner {
  opacity: 0;
  pointer-events: none;
}

.doc-tree-scroll,
.toc-inner {
  transition: opacity 0.12s ease;
}

/* 栏顶控制行：展开时按钮靠内容一侧，收起后居中显示在细栏里 */
.pane-head {
  flex: 0 0 20px;
  display: flex;
  align-items: center;
  justify-content: flex-end;
  margin-bottom: 4px;
}

.pane-head-right {
  justify-content: flex-start;
}

.doc-tree.is-collapsed .pane-head,
.toc-sidebar.is-collapsed .pane-head {
  justify-content: center;
}

/* 折叠把手 */
.pane-toggle {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  padding: 0;
  font-size: 11px;
  color: var(--el-text-color-secondary, #909399);
  background: transparent;
  border: 1px solid var(--el-border-color-light, #e4e7ed);
  border-radius: 4px;
  cursor: pointer;
  transition:
    color 0.15s,
    border-color 0.15s,
    background 0.15s;
}

.pane-toggle:hover {
  color: var(--el-color-primary, #409eff);
  border-color: var(--el-color-primary, #409eff);
  background: var(--el-fill-color-light, #f5f7fa);
}

.doc-tree-scroll {
  flex: 1;
  min-width: 168px;
  overflow-y: auto;
}

.doc-tree-group + .doc-tree-group {
  margin-top: 0;
}

/* 分组折叠栏：无卡片无边框，整行紧挨着平铺，悬停/展开用轻底色区分 */
.doc-tree-group-head {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  box-sizing: border-box;
  margin: 0;
  padding: 7px 8px;
  font: inherit;
  text-align: left;
  color: var(--el-text-color-regular, #606266);
  background: transparent;
  border: none;
  border-radius: 6px;
  cursor: pointer;
  user-select: none;
  transition:
    color 0.15s,
    background 0.15s;
}

.doc-tree-group-head:hover {
  color: var(--el-color-primary, #409eff);
  background: var(--el-fill-color-light, #f5f7fa);
}

.doc-tree-group-head.open {
  color: var(--el-color-primary, #409eff);
}

.doc-tree-group-head.open .doc-group-caret {
  color: var(--el-color-primary, #409eff);
}

.doc-tree-group-name {
  flex: 1;
  min-width: 0;
  font-size: 13px;
  font-weight: 600;
  letter-spacing: 0.02em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 箭头开启/收起都带一点回弹 */
.doc-group-caret {
  flex-shrink: 0;
  font-size: 11px;
  opacity: 0.55;
  transition:
    transform 0.34s cubic-bezier(0.34, 1.56, 0.64, 1),
    opacity 0.15s,
    color 0.15s;
}

.doc-group-caret.open {
  transform: rotate(90deg);
  opacity: 1;
}

/* 展开后的文档区：左侧竖线做树形引导 */
.doc-tree-children {
  margin: 2px 0 4px 12px;
  padding-left: 8px;
  border-left: 1px solid var(--el-border-color, #dcdfe6);
}

.doc-tree-children.is-root {
  margin: 0;
  padding-left: 0;
  border-left: none;
}

/* 文档条目：选中态整行实心主题色胶囊；标题下方显示该文档自己的修改时间 */
.doc-tree-item {
  display: flex;
  flex-direction: column;
  gap: 1px;
  font-size: 13px;
  color: var(--el-text-color-regular, #606266);
  padding: 5px 8px;
  border-radius: 6px;
  cursor: pointer;
  transition:
    color 0.15s,
    background 0.15s;
}

.doc-tree-item-title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.doc-tree-item-time {
  font-size: 11px;
  line-height: 1.35;
  font-weight: 400;
  color: var(--el-text-color-secondary, #9aa0a6);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.doc-tree-item:hover {
  color: var(--el-color-primary, #409eff);
  background: var(--el-fill-color-light, #f5f7fa);
}

.doc-tree-item:hover .doc-tree-item-time {
  color: var(--el-color-primary, #409eff);
  opacity: 0.75;
}

.doc-tree-item.active {
  color: #fff;
  background: var(--el-color-primary, #409eff);
  font-weight: 600;
}

.doc-tree-item.active .doc-tree-item-time {
  color: rgba(255, 255, 255, 0.78);
}

/* 二级折叠栏：嵌套在分组内，标题更轻量 */
.doc-tree-subgroup + .doc-tree-subgroup {
  margin-top: 0;
}

.doc-tree-subgroup-head {
  padding: 5px 8px;
}

.doc-tree-subgroup .doc-tree-group-name {
  font-size: 12px;
  font-weight: 500;
}

.doc-tree-subgroup .doc-tree-children {
  margin-left: 10px;
  padding-left: 6px;
}

.toc-sidebar {
  position: relative;
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  width: 200px;
  flex-shrink: 0;
  overflow: hidden;
  border-left: 1px solid var(--el-border-color-light, #e4e7ed);
  padding-left: 16px;
  transition:
    width 0.18s ease,
    padding 0.18s ease;
}

/* 向右收起：同样只剩细栏 */
.toc-sidebar.is-collapsed {
  width: 26px;
  padding-left: 0;
}

/* 目录本身滚动 */
.toc-inner {
  flex: 1;
  min-width: 168px;
  overflow-x: hidden;
  overflow-y: auto;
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

.drawer-tree .doc-tree-item {
  font-size: 14px;
  padding: 7px 10px;
}

.drawer-tree .doc-tree-group-head {
  padding: 8px 10px;
}

.drawer-tree .doc-tree-subgroup-head {
  padding: 6px 8px;
}

.toc-drawer-nav {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.toc-drawer-nav .toc-item {
  font-size: 14px;
  padding: 6px 8px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.toc-drawer-nav .toc-h2 { padding-left: 20px; }
.toc-drawer-nav .toc-h3 { padding-left: 32px; }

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

/* 内容区整页加载态：切文档时立即出现，正文到达后再替换 */
.doc-loading-page {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 40px 0;
  font-size: 14px;
  color: var(--el-text-color-secondary, #909399);
}

.doc-loading-icon {
  font-size: 28px;
  color: var(--el-color-primary, #409eff);
  animation: doc-loading-spin 1s linear infinite;
}

@keyframes doc-loading-spin {
  to {
    transform: rotate(360deg);
  }
}

.doc-error {
  color: #f56c6c;
  padding: 20px;
}

@media (max-width: 768px) {
  .doc-viewer {
    padding: 8px 12px;
  }

  .doc-top {
    flex-wrap: wrap;
    gap: 4px;
  }

  .doc-meta {
    padding-top: 0;
  }

  .search-row {
    max-width: 100%;
  }

  .search-results {
    max-width: 100%;
    max-height: 40vh;
  }

  .doc-content {
    padding-right: 0;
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
.dark .doc-tree-item { color: #bbb; }
.dark .doc-tree-item-time { color: #888; }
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
