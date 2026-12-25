<template>
  <div class="package-manager">
    <!-- 筛选、搜索与操作 -->
    <section class="pm-controls">
      <div class="pm-filters">
        <div class="pm-tabs" role="tablist" aria-label="插件分类">
          <button
            v-for="tab in categoryTabs"
            :key="tab.value"
            type="button"
            class="pm-tab"
            :class="{ 'is-active': category === tab.value }"
            role="tab"
            :aria-selected="category === tab.value"
            @click="category = tab.value"
          >
            <span>{{ tab.label }}</span>
            <span class="pm-tab-count">{{ tab.count }}</span>
          </button>
        </div>
        <!-- 自启动分类下再按启用状态过滤：全部可开关 / 已启用 / 未启用 -->
        <div
          v-if="category === 'autostart'"
          class="pm-tabs pm-tabs-sub"
          role="tablist"
          aria-label="自启动状态"
        >
          <button
            v-for="tab in autoStartTabs"
            :key="tab.value"
            type="button"
            class="pm-tab"
            :class="{ 'is-active': autoStartScope === tab.value }"
            role="tab"
            :aria-selected="autoStartScope === tab.value"
            @click="autoStartScope = tab.value"
          >
            <span>{{ tab.label }}</span>
            <span class="pm-tab-count">{{ tab.count }}</span>
          </button>
        </div>
      </div>
      <div class="pm-controls-right">
        <ElInput v-model="keyword" class="search-input" placeholder="搜索插件名称、目录或描述…" clearable>
          <template #prefix>
            <ElIcon><Search /></ElIcon>
          </template>
        </ElInput>
        <ElBadge
          :value="activeTasks.length"
          :hidden="!activeTasks.length"
          :max="99"
          class="queue-trigger"
        >
          <ElButton :icon="Download" @click="queueVisible = true">下载队列</ElButton>
        </ElBadge>
        <label class="cloud-toggle">
          <ElSwitch v-model="showCloud" size="small" />
          <span>显示云端插件</span>
        </label>
        <ElButton
          :icon="Refresh"
          circle
          :loading="loading"
          title="刷新列表"
          aria-label="刷新列表"
          @click="refresh"
        />
        <ElButton type="primary" :icon="Plus" @click="installVisible = true">安装插件</ElButton>
      </div>
    </section>

    <!-- 插件列表 -->
    <section class="pm-content">
      <div v-if="loading && !libs.length" class="lib-list">
        <div v-for="n in 6" :key="n" class="sk-row">
          <span class="sk-block sk-avatar"></span>
          <div class="sk-lines">
            <span class="sk-block sk-line w30"></span>
            <span class="sk-block sk-line w60"></span>
            <span class="sk-block sk-line w45"></span>
          </div>
          <span class="sk-block sk-pill"></span>
        </div>
      </div>
      <div
        v-else-if="!filteredLibs.length && cloudLoading && category === 'downloadable'"
        class="state-panel"
      >
        <div class="state-icon">
          <ElIcon class="is-loading" :size="26"><Loading /></ElIcon>
        </div>
        <div class="state-text">
          <strong>正在加载云端插件…</strong>
          <span>正在从云端索引读取插件清单</span>
        </div>
      </div>
      <div v-else-if="!filteredLibs.length" class="state-panel">
        <div class="state-icon">
          <ElIcon :size="28"><Box /></ElIcon>
        </div>
        <div class="state-text">
          <strong>{{ emptyTitle }}</strong>
          <span>{{ emptyHint }}</span>
        </div>
        <ElButton v-if="hasFilter" type="primary" plain @click="clearFilters">清除筛选</ElButton>
      </div>
      <template v-else>
        <div class="lib-list">
          <article
            v-for="lib in visibleLibs"
            :key="lib.name"
            class="lib-row"
            :class="{ 'is-cloud': !lib.local }"
          >
            <div class="lib-avatar" :class="[`tone-${toneOf(lib.name)}`, { 'has-img': !!lib.icon }]">
              <img
                v-if="lib.icon"
                :src="lib.icon"
                class="lib-avatar-img"
                :alt="lib.title || lib.name"
                @error="lib.icon = ''"
              />
              <template v-else>{{ iconChar(lib) }}</template>
            </div>

            <div class="lib-main">
              <div class="lib-title-row">
                <h3 class="lib-name" :title="lib.title || lib.name">{{ lib.title || lib.name }}</h3>
                <span v-if="lib.version" class="lib-version">v{{ lib.version }}</span>
                <div
                  v-if="lib.local || lib.builtin || lib.warn || (lib.local && lib.autoUpdate)"
                  class="lib-badges"
                >
                  <span v-if="lib.local" class="pill pill-success">已安装</span>
                  <span v-if="lib.builtin" class="pill pill-info">内置</span>
                  <span
                    v-if="lib.local && lib.autoUpdate"
                    class="pill pill-primary"
                    title="nebula.ini 已开启启动自动检测更新"
                  >
                    自动更新
                  </span>
                  <span
                    v-if="lib.versionState === 'latest'"
                    class="pill pill-success"
                    :title="`本地 v${lib.version} 与云端版本一致`"
                  >
                    最新
                  </span>
                  <span
                    v-else-if="lib.versionState === 'ahead'"
                    class="pill pill-info"
                    :title="`本地 v${lib.version}，云端 v${lib.cloudVersion}，本地版本更高`"
                  >
                    最新?
                  </span>
                  <span
                    v-if="lib.hasUpdate"
                    class="pill pill-warning"
                    :title="`本地 v${lib.version || '?'}，云端 v${lib.cloudVersion}，点击「更新」升级`"
                  >
                    可更新 v{{ lib.cloudVersion }}
                  </span>
                  <span v-if="lib.warn" class="pill pill-danger" :title="lib.warn">适配警告</span>
                </div>
              </div>

              <div class="lib-sub">
                <span v-if="lib.author" class="lib-author">{{ lib.author }}</span>
                <span v-if="lib.author" class="lib-sep">/</span>
                <code class="lib-dir" :title="lib.name">{{ lib.name }}</code>
                <template v-if="lib.local || lib.count || lib.updated">
                  <span v-if="lib.local" class="meta-chip">{{ fmtSize(lib.size) }}</span>
                  <span v-if="lib.count" class="meta-chip">{{ lib.count }} 个文件</span>
                  <span v-if="lib.updated" class="meta-chip" :title="`更新时间：${fmtTime(lib.updated)}`">
                    {{ fmtTime(lib.updated) }}
                  </span>
                </template>
              </div>

              <div class="lib-desc-wrap" :class="{ 'is-expanded': isExpanded(lib.name) }">
                <div
                  :ref="(el) => setDescEl(lib.name, el)"
                  class="lib-desc"
                  :class="{ expanded: isExpanded(lib.name), collapsible: overflowing[lib.name] }"
                  :style="descStyle(lib.name)"
                  @click.stop="onDescClick(lib.name, $event)"
                  @transitionend="onDescTransitionEnd(lib.name, $event)"
                  v-html="renderDesc(lib.desc)"
                ></div>
                <button
                  v-if="overflowing[lib.name]"
                  type="button"
                  class="lib-desc-more"
                  :class="{ expanded: isExpanded(lib.name) }"
                  :title="isExpanded(lib.name) ? '收起' : '展开'"
                  :aria-label="isExpanded(lib.name) ? '收起描述' : '展开描述'"
                  @click.stop="toggleDesc(lib.name)"
                >
                  <span></span><span></span><span></span>
                </button>
              </div>
              <p v-if="lib.warn" class="lib-warn">{{ lib.warn }}</p>
            </div>

            <div class="lib-side" @click.stop>
              <div class="lib-side-top">
                <ElButton
                  v-if="lib.local && !lib.builtin"
                  text
                  circle
                  size="small"
                  type="danger"
                  :icon="Delete"
                  :loading="removing === lib.name"
                  title="删除插件"
                  aria-label="删除插件"
                  @click="remove(lib.name)"
                />
                <div
                  v-if="canAutoStart(lib)"
                  class="autostart"
                  title="自启动：立即在当前进程加载或关闭该插件，并在下次启动时自动生效"
                >
                  <ElSwitch
                    size="small"
                    :model-value="!!lib.autoStart"
                    :loading="autoStartBusy === lib.name"
                    :disabled="autoStartBusy === lib.name"
                    @click.stop
                    @change="(val) => setAutoStart(lib, val)"
                  />
                </div>
              </div>
              <div class="lib-side-bottom">
                <ElButton
                  link
                  size="small"
                  :icon="Document"
                  :disabled="!lib.docs"
                  :title="lib.docs ? '查看该插件的文档' : '该插件没有文档'"
                  @click="openDocs(lib)"
                >
                  文档
                </ElButton>
                <ElButton
                  v-if="lib.cloud"
                  size="small"
                  :type="!lib.local || lib.hasUpdate ? 'primary' : 'default'"
                  :icon="lib.hasUpdate ? Refresh : Download"
                  :loading="!!cloudInstalling[lib.name]"
                  @click="installCloud(lib)"
                >
                  {{ lib.hasUpdate ? '更新' : lib.local ? '重新下载' : '下载' }}
                </ElButton>
              </div>
            </div>
          </article>
          <!-- 懒加载哨兵：进入视口后追加下一批行 -->
          <div
            v-if="hasMore"
            ref="loadMoreEl"
            class="lib-load-more"
            @click="loadMore"
          >
            <ElIcon class="is-loading" :size="14"><Loading /></ElIcon>
            <span>已显示 {{ visibleLibs.length }} / {{ filteredLibs.length }}，向下滚动加载更多</span>
          </div>
        </div>
      </template>
    </section>

    <!-- 下载队列抽屉：展示未完成的装库任务，支持暂停 / 继续 / 取消 -->
    <ElDrawer v-model="queueVisible" :size="queueDrawerSize" class="queue-drawer">
      <template #header>
        <div class="queue-drawer-head">
          <div class="queue-drawer-mark">
            <ElIcon :size="17"><Download /></ElIcon>
          </div>
          <div class="queue-drawer-titles">
            <strong class="detail-drawer-title">下载队列</strong>
            <span v-if="activeTasks.length" class="queue-count">
              {{ activeTasks.length }} 个任务进行中
            </span>
          </div>
        </div>
      </template>
      <div v-if="activeTasks.length" class="queue-list">
        <div v-for="task in activeTasks" :key="task.id" class="queue-item">
          <div class="queue-main">
            <div class="queue-line">
              <span class="queue-name" :title="task.source">{{ task.name || task.source }}</span>
              <ElTag size="small" :type="taskTagType(task)" effect="plain">
                {{ taskStateText(task) }}
              </ElTag>
            </div>
            <ElProgress
              :percentage="taskBarPercent(task)"
              :indeterminate="taskIndeterminate(task)"
              :stroke-width="6"
              :show-text="false"
            />
            <div class="queue-meta">{{ taskMeta(task) }}</div>
          </div>
          <div class="queue-ops">
            <ElButton
              link
              size="small"
              :icon="task.paused ? VideoPlay : VideoPause"
              :loading="taskBusy[task.id] === 'pause'"
              @click="toggleTaskPause(task)"
            >
              {{ task.paused ? '继续' : '暂停' }}
            </ElButton>
            <ElButton
              link
              size="small"
              type="danger"
              :icon="Close"
              :loading="taskBusy[task.id] === 'cancel'"
              @click="cancelTask(task)"
            >
              取消
            </ElButton>
          </div>
        </div>
      </div>
      <div v-else class="queue-empty">
        <div class="state-icon">
          <ElIcon :size="26"><Download /></ElIcon>
        </div>
        <span>暂无下载任务</span>
      </div>
    </ElDrawer>

    <!-- 仓库安装 -->
    <ElDialog v-model="installVisible" width="520px" class="install-dialog" align-center>
      <template #header>
        <div class="dialog-head">
          <div class="dialog-mark">
            <ElIcon :size="19"><Link /></ElIcon>
          </div>
          <div class="dialog-head-text">
            <strong>从仓库安装插件</strong>
            <span>填写仓库链接或 owner/repo，安装完成后会自动启动</span>
          </div>
        </div>
      </template>
      <div class="install-body">
        <ElInput
          v-model="source"
          placeholder="GitHub / Gitee 链接或 owner/repo，如 cjxpj/rust-nebula（可加 #分支）"
          :disabled="installing"
          clearable
          size="large"
          @keyup.enter="install"
        >
          <template #prefix>
            <ElIcon><Link /></ElIcon>
          </template>
        </ElInput>
        <div class="install-tip-card">
          <ElIcon :size="16"><InfoFilled /></ElIcon>
          <p>
            支持 GitHub / Gitee 仓库链接或 <code>owner/repo</code>，加 <code>#分支</code>
            可指定版本；安装会依次进入下载队列并自动启动该插件。
          </p>
        </div>
      </div>
      <template #footer>
        <ElButton :disabled="installing" @click="installVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="installing" @click="install">安装插件</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick, inject } from 'vue'
import MarkdownIt from 'markdown-it'
import { apiPost, onPush } from '@/api.js'
import {
  Refresh,
  Loading,
  Box,
  Download,
  Document,
  Search,
  Delete,
  Link,
  Plus,
  InfoFilled,
  VideoPause,
  VideoPlay,
  Close,
} from '@element-plus/icons-vue'

// 打开标签页：库文档随库下载到 pkg/<库>/管理面板/文档/，直接用面板的 doc-lib 标签读本地文档。
const navigate = inject('navigate', null)

// 云端库列表本地缓存：打开面板先显示上次结果，后台再拉最新索引。
const CLOUD_CACHE_KEY = 'nebula_pkg_cloud_cache'
function readCloudCache() {
  try {
    const v = JSON.parse(localStorage.getItem(CLOUD_CACHE_KEY) || '[]')
    return Array.isArray(v) ? v : []
  } catch {
    return []
  }
}
function writeCloudCache(list) {
  try {
    localStorage.setItem(CLOUD_CACHE_KEY, JSON.stringify(list))
  } catch {
    // 浏览器禁用存储时忽略，不影响本次列表展示。
  }
}

const libs = ref([])
const cloudLibs = ref(readCloudCache())
const loading = ref(false)
const cloudLoading = ref(false)
const installing = ref(false)
const installVisible = ref(false)
const removing = ref('')
const autoStartBusy = ref('')
const cloudInstalling = ref({})
const tasks = ref([])
const taskBusy = ref({})
const source = ref('')
const expanded = ref({})
const overflowing = ref({})
const descHeights = ref({})
const descEls = new Map()

// 云端库默认一起显示：本地库与索引里的云端库共用这一张列表。
const showCloud = ref(true)
const keyword = ref('')
// 分类筛选默认查看已安装，并记住上次切换结果，刷新后沿用。
const CATEGORY_KEY = 'nebula_pkg_category'
const CATEGORY_VALUES = ['all', 'installed', 'downloadable', 'autostart']
function readCategory() {
  try {
    const v = localStorage.getItem(CATEGORY_KEY)
    return CATEGORY_VALUES.includes(v) ? v : 'installed'
  } catch {
    return 'installed'
  }
}
function writeCategory(v) {
  try {
    localStorage.setItem(CATEGORY_KEY, v)
  } catch {
    // 浏览器禁用存储时忽略，不影响本次筛选。
  }
}
const category = ref(readCategory())
watch(category, writeCategory)
// 自启动分类的状态过滤：all = 全部可开关 / on = 已启用 / off = 未启用。
const autoStartScope = ref('all')
const queueVisible = ref(false)
// 抽屉宽度：窄视口退成 92%，避免固定宽度在手机上溢出。
const viewportWidth = ref(window.innerWidth)
const queueDrawerSize = computed(() => (viewportWidth.value < 768 ? '92%' : '380px'))

// 仓库地址归一：本地目录名与云端库名不一致时（如带空格 / 不同短名）仍能按地址认出同一个库。
function normSource(v) {
  return String(v || '')
    .trim()
    .replace(/^https?:\/\//i, '')
    .replace(/\.git$/i, '')
    .replace(/\/+$/, '')
    .toLowerCase()
}

// 版本号解析：与后端 $比较最新版本号$ 保持一致（忽略开头 v，按 . 分段取每段开头数字）。
function parseVersion(v) {
  const text = String(v || '')
    .trim()
    .replace(/^[vV]/, '')
  if (!text) return null
  let hasDigit = false
  const parts = text.split('.').map((part) => {
    const m = /^\d+/.exec(part)
    if (m) hasDigit = true
    return m ? Number(m[0]) : 0
  })
  return hasDigit ? parts : null
}

// 比较本地与云端版本：缺失段按 0 处理，返回 1（本地更高）/ 0（一致）/ -1（云端更高），任一方无法解析返回 null。
function compareVersion(local, remote) {
  const a = parseVersion(local)
  const b = parseVersion(remote)
  if (!a || !b) return null
  const len = Math.max(a.length, b.length)
  for (let i = 0; i < len; i++) {
    const x = a[i] || 0
    const y = b[i] || 0
    if (x !== y) return x > y ? 1 : -1
  }
  return 0
}

// 本地库 + 云端库合并：同名或同仓库地址视为同一个库（卡片取本地清单，再挂上下载地址），
// 云端独有的库补在后面，等用户点「下载」。
const mergedLibs = computed(() => {
  const builtinNames = new Set(
    libs.value.filter((lib) => lib.builtin).map((lib) => lib.name)
  )
  const rows = libs.value.map((lib) => ({
    ...lib,
    local: true,
    cloud: false,
    cloudVersion: '',
    hasUpdate: false,
    versionState: '',
    autoStart: !!lib.autoStart,
    autoStartDeclared: !!lib.autoStartDeclared,
    docs: !!lib.docs,
  }))
  const byName = new Map(rows.map((row) => [row.name, row]))
  const bySource = new Map()
  for (const row of rows) {
    const key = normSource(row.address)
    if (key && !bySource.has(key)) bySource.set(key, row)
  }
  const extra = []
  const extraBySource = new Map()
  for (const cloud of cloudLibs.value) {
    // 内置库即使出现在云端清单里，也不作为「可下载」项展示。
    if (builtinNames.has(cloud.name)) continue
    const srcKey = normSource(cloud.source)
    const hit = byName.get(cloud.name) || (srcKey && bySource.get(srcKey))
    if (hit) {
      hit.cloud = true
      if (!hit.source) hit.source = cloud.source
      if (!hit.desc) hit.desc = cloud.desc
      if (!hit.icon) hit.icon = cloud.icon
      if (!hit.author) hit.author = cloud.author
      // 本地与云端版本都在时比对：云端更高标记「可更新」，一致标记「最新」，本地更高标记「最新?」。
      if (cloud.version) {
        hit.cloudVersion = cloud.version
        if (!hit.version) hit.version = cloud.version
        else {
          const diff = compareVersion(hit.version, cloud.version)
          if (diff > 0) hit.versionState = 'ahead'
          else if (diff === 0) hit.versionState = 'latest'
          else if (diff < 0) hit.hasUpdate = true
        }
      }
      if (!hit.docs) hit.docs = !!cloud.docs
      continue
    }
    // 云端清单里同仓库地址的别名条目不重复生成卡片。
    if (srcKey && extraBySource.has(srcKey)) continue
    const row = {
      name: cloud.name,
      title: cloud.title,
      author: cloud.author,
      version: cloud.version,
      cloudVersion: cloud.version || '',
      hasUpdate: false,
      versionState: '',
      desc: cloud.desc,
      icon: cloud.icon || '',
      source: cloud.source,
      builtin: false,
      local: false,
      cloud: true,
      autoStart: false,
      docs: !!cloud.docs,
      adapt: cloud.adapt || '',
      warn: cloud.warn || '',
      size: 0,
    }
    extra.push(row)
    if (srcKey) extraBySource.set(srcKey, row)
  }
  return [...rows, ...extra]
})

// 按「显示云端 / 关键词」过滤后的基础列表；分类标签的数量也基于它统计。
const searchedLibs = computed(() => {
  let list = showCloud.value ? mergedLibs.value : mergedLibs.value.filter((lib) => lib.local)
  const kw = keyword.value.trim().toLowerCase()
  if (kw) {
    list = list.filter((lib) =>
      [lib.name, lib.title, lib.desc].some((v) => String(v || '').toLowerCase().includes(kw))
    )
  }
  return list
})

// 可开关自启动的库：本地已安装、声明了 自启动（true / false），且不是管理面板（面板由引擎固定优先启动）。
function canAutoStart(lib) {
  return !!lib.local && lib.name !== '管理面板' && !!lib.autoStartDeclared
}

// 分类标签与各自数量：全部 / 已安装 / 可下载 / 自启动（自启动数量按可开关的全部库统计）。
const categoryTabs = computed(() => {
  const base = searchedLibs.value
  return [
    { label: '全部', value: 'all', count: base.length },
    { label: '已安装', value: 'installed', count: base.filter((lib) => lib.local).length },
    {
      label: '可下载',
      value: 'downloadable',
      count: base.filter((lib) => lib.cloud && !lib.local).length,
    },
    {
      label: '自启动',
      value: 'autostart',
      count: base.filter(canAutoStart).length,
    },
  ]
})

// 自启动分类下的状态过滤标签与数量。
const autoStartTabs = computed(() => {
  const base = searchedLibs.value.filter(canAutoStart)
  return [
    { label: '全部', value: 'all', count: base.length },
    { label: '已启用', value: 'on', count: base.filter((lib) => lib.autoStart).length },
    { label: '未启用', value: 'off', count: base.filter((lib) => !lib.autoStart).length },
  ]
})

// 在基础列表上按当前分类与自启动状态过滤。
const filteredLibs = computed(() => {
  const list = searchedLibs.value
  if (category.value === 'installed') return list.filter((lib) => lib.local)
  if (category.value === 'downloadable') return list.filter((lib) => lib.cloud && !lib.local)
  if (category.value === 'autostart') {
    const autoList = list.filter(canAutoStart)
    if (autoStartScope.value === 'on') return autoList.filter((lib) => lib.autoStart)
    if (autoStartScope.value === 'off') return autoList.filter((lib) => !lib.autoStart)
    return autoList
  }
  return list
})

// 懒加载：首屏只挂载一批卡片，滚动到底部再追加，避免库多时一次性创建全部 DOM。
const BATCH_SIZE = 24
const visibleCount = ref(BATCH_SIZE)
const visibleLibs = computed(() => filteredLibs.value.slice(0, visibleCount.value))
const hasMore = computed(() => visibleLibs.value.length < filteredLibs.value.length)
const loadMoreEl = ref(null)
let loadMoreObserver = null

// 追加下一批卡片，直到渲染完全部筛选结果。
function loadMore() {
  if (!hasMore.value) return
  visibleCount.value = Math.min(filteredLibs.value.length, visibleCount.value + BATCH_SIZE)
}

// 观察底部哨兵：进入视口就追加一批；追加后哨兵仍在视口内时重新观察，继续补满视口。
function attachLoadMoreObserver() {
  const el = loadMoreEl.value
  if (!el || typeof IntersectionObserver === 'undefined') return
  if (!loadMoreObserver) {
    loadMoreObserver = new IntersectionObserver(
      (entries) => {
        if (!entries.some((entry) => entry.isIntersecting)) return
        loadMore()
        nextTick(() => {
          const node = loadMoreEl.value
          if (!node || !loadMoreObserver) return
          loadMoreObserver.unobserve(node)
          loadMoreObserver.observe(node)
        })
      },
      { rootMargin: '240px 0px' }
    )
  }
  loadMoreObserver.disconnect()
  loadMoreObserver.observe(el)
}

// 筛选条件变化后从第一批重新开始。
watch([keyword, category, showCloud, autoStartScope], () => {
  visibleCount.value = BATCH_SIZE
})

// 哨兵出现 / 消失时绑定或解绑观察器。
watch(hasMore, async (more) => {
  if (!more) {
    loadMoreObserver?.disconnect()
    return
  }
  await nextTick()
  attachLoadMoreObserver()
})

const hasFilter = computed(
  () =>
    !!keyword.value.trim() ||
    category.value !== 'all' ||
    !showCloud.value ||
    (category.value === 'autostart' && autoStartScope.value !== 'all')
)

const emptyTitle = computed(() => {
  if (keyword.value.trim()) return '没有找到匹配的插件'
  if (category.value === 'downloadable') return '没有可下载的云端插件'
  if (category.value === 'autostart') {
    if (autoStartScope.value === 'on') return '没有已启用自启动的插件'
    if (autoStartScope.value === 'off') return '所有可自启动的插件都已启用'
    return '没有可设置自启动的插件'
  }
  if (!showCloud.value) return '本地没有插件'
  return '还没有可用插件'
})

const emptyHint = computed(() => {
  if (keyword.value.trim()) return '换个关键词，或清除筛选条件再看看'
  if (category.value === 'downloadable') {
    return cloudLibs.value.length ? '所有云端插件都已下载到本地' : '点击右上角刷新按钮从云端同步插件索引'
  }
  if (category.value === 'autostart') {
    if (autoStartScope.value === 'on') return '在插件卡片上打开自启动开关即可启用'
    if (autoStartScope.value === 'off') return '关闭插件卡片上的自启动开关即可恢复未启用'
    return '安装本地插件后即可在卡片上开关自启动'
  }
  if (!showCloud.value) return '勾选「显示云端插件」看看能下载什么'
  return '可以从仓库安装一个插件，或稍后刷新列表'
})

function clearFilters() {
  keyword.value = ''
  category.value = 'all'
  autoStartScope.value = 'all'
  showCloud.value = true
}

// 卡片头像：用名字的哈希取一组 Element Plus 语义色，背景由 currentColor 混出，明暗主题都成立。
const TONES = ['primary', 'success', 'warning', 'danger', 'info']
function toneOf(name) {
  let h = 0
  for (let i = 0; i < (name || '').length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0
  return TONES[h % TONES.length]
}

function iconChar(lib) {
  return String(lib?.title || lib?.name || '?').charAt(0).toUpperCase()
}

// 插件仓库描述按 Markdown 渲染：禁用原始 HTML，保留换行与自动链接，链接在新窗口打开。
const descMd = new MarkdownIt({ html: false, linkify: true, breaks: true })
const defaultLinkOpen =
  descMd.renderer.rules.link_open ||
  ((tokens, idx, options, env, self) => self.renderToken(tokens, idx, options))
descMd.renderer.rules.link_open = (tokens, idx, options, env, self) => {
  tokens[idx].attrSet('target', '_blank')
  tokens[idx].attrSet('rel', 'noopener noreferrer')
  return defaultLinkOpen(tokens, idx, options, env, self)
}
const descHtmlCache = new Map()

// 描述文本转渲染后的 HTML：空描述显示占位文案，结果按原文缓存避免重复解析。
function renderDesc(desc) {
  const text = String(desc ?? '').trim()
  if (!text) return '暂无描述'
  const hit = descHtmlCache.get(text)
  if (hit !== undefined) return hit
  let html
  try {
    html = descMd.render(text)
  } catch {
    html = descMd.utils.escapeHtml(text).replace(/\n/g, '<br>')
  }
  if (descHtmlCache.size > 500) descHtmlCache.clear()
  descHtmlCache.set(text, html)
  return html
}

// 点击描述里的链接时只打开链接，不触发展开 / 收起。
function onDescClick(name, e) {
  if (e?.target?.closest?.('a')) return
  toggleDesc(name)
}

// 记录每张卡片描述节点，用于判断是否真的超过两行。
function setDescEl(name, el) {
  if (el) descEls.set(name, el)
  else descEls.delete(name)
}

function isExpanded(name) {
  return !!expanded.value[name]
}

// 过渡期间的高度：给 max-height 一个像素目标值，让展开 / 收起可平滑动画。
function descStyle(name) {
  const h = descHeights.value[name]
  return h ? { maxHeight: h + 'px' } : {}
}

// 只有被折叠的长描述才允许点击展开 / 收起。
function toggleDesc(name) {
  if (!overflowing.value[name]) return
  const el = descEls.get(name)
  const willExpand = !expanded.value[name]
  if (el) {
    // 记录完整内容高度，作为展开目标高度；收起时先钉住当前高度再释放。
    descHeights.value = { ...descHeights.value, [name]: el.scrollHeight }
  }
  expanded.value = { ...expanded.value, [name]: willExpand }
  if (!willExpand) {
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const next = { ...descHeights.value }
        delete next[name]
        descHeights.value = next
      })
    })
  }
}

// max-height 过渡结束后清掉固定高度，展开态改为内容自适应。
function onDescTransitionEnd(name, e) {
  if (e.target !== descEls.get(name) || e.propertyName !== 'max-height') return
  if (!descHeights.value[name]) return
  const next = { ...descHeights.value }
  delete next[name]
  descHeights.value = next
}

// 比较 scrollHeight 与 clientHeight，重新标记哪些描述需要折叠。
function measureDescriptions() {
  const next = {}
  for (const [name, el] of descEls) {
    if (!el) continue
    next[name] = expanded.value[name] || el.scrollHeight > el.clientHeight + 1
  }
  overflowing.value = next
}

// 字节数 → 人类可读大小
function fmtSize(n) {
  if (!n) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let v = n
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${i === 0 ? v : v.toFixed(1)} ${units[i]}`
}

// Unix 秒 → 本地日期时间（库目录 mtime，安装 / 更新时刷新）
function fmtTime(ts) {
  if (!ts) return '—'
  const d = new Date(ts * 1000)
  if (Number.isNaN(d.getTime())) return '—'
  const p = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

// 打开该库的文档：库文档随库一起下载到 pkg/<库>/管理面板/文档/，用面板的 doc-lib 标签页直接读本地文档。
function openDocs(lib) {
  if (!lib.docs) return
  if (navigate) navigate('doc-lib:' + lib.name)
}

// 本地库优先：pkg_list 一返回就结束整页 loading，云端库改为后台异步加载。
// 打开页面只读本地缓存，不联网；只有手动刷新才让服务端同步云端索引。
async function load(opts = {}) {
  loading.value = true
  try {
    const d = await apiPost({ type: 'pkg_list' })
    libs.value = Array.isArray(d?.libs) ? d.libs : []
  } catch (e) {
    console.error('加载插件列表失败:', e)
    ElMessage.error('加载插件列表失败：' + (e?.message || e))
    libs.value = []
  } finally {
    loading.value = false
  }
  await nextTick()
  measureDescriptions()
  loadCloudLibs(!!opts.refreshCloud)
}

// 刷新按钮：重读本地列表，并强制服务端重新同步云端插件索引。
function refresh() {
  load({ refreshCloud: true })
}

// 云端库独立加载：失败只影响云端区，本地库照常可用。
// 连续刷新时用请求序号丢弃过期响应；后台刷新每加载完一个仓库会推送 pkg_cloud_update。
let cloudReqId = 0
let cloudPushSeq = 0
let offCloudPush = null

function onCloudPush(msg) {
  if (!msg || typeof msg !== 'object') return
  if (msg.type !== 'pkg_cloud_update' && msg.type !== 'pkg_cloud_done') return
  let data = msg.data || {}
  if (typeof data === 'string') {
    try { data = JSON.parse(data) } catch { data = {} }
  }
  const list = Array.isArray(data.libs) ? data.libs : []
  cloudPushSeq++
  cloudLibs.value = list
  writeCloudCache(list)
  if (msg.type === 'pkg_cloud_done') {
    cloudLoading.value = false
    if (!list.length) {
      ElMessage.warning('云端插件列表获取失败，请检查网络后重试')
    }
    nextTick(() => measureDescriptions())
  } else {
    cloudLoading.value = true
  }
}

async function loadCloudLibs(refresh = false) {
  const id = ++cloudReqId
  const seq = cloudPushSeq
  // 已有本地缓存时直接展示，不占位加载；只有手动刷新才需要等云端同步。
  if (refresh || !cloudLibs.value.length) cloudLoading.value = refresh
  try {
    // refresh=true 时服务端才后台联网同步云端索引并逐个仓库推送；普通打开只返回本地缓存。
    const c = await apiPost(
      { type: 'pkg_catalog', data: { refresh: !!refresh } },
      { timeout: 90000, noRetry: true }
    )
    if (id !== cloudReqId) return
    // 请求期间已收到推送时，以推送的新快照为准，避免旧响应把新条目盖掉。
    if (seq === cloudPushSeq) {
      const list = Array.isArray(c?.libs) ? c.libs : []
      if (list.length || !cloudLibs.value.length) {
        cloudLibs.value = list
        writeCloudCache(list)
      }
    }
    cloudLoading.value = !!c?.refreshing
  } catch (e) {
    if (id !== cloudReqId) return
    // 老版面板词库没有 pkg_catalog，云端库区留空即可，不影响本地库管理。
    console.error('加载云端插件列表失败:', e)
    // 保留上次缓存，只提示刷新失败，避免网络抖动把已有列表清空。
    if (!cloudLibs.value.length) ElMessage.warning('云端插件列表获取失败，请检查网络后重试')
    cloudLoading.value = false
  } finally {
    if (id === cloudReqId) {
      await nextTick()
      measureDescriptions()
    }
  }
}

// 下载队列：pkg_install 只返回任务号，进度靠 pkg_task_list 轮询。
// pendingInstalls 记录本页面发起的任务（任务号 → 提示信息），结束后按状态提示并刷新库列表。
const pendingInstalls = new Map()
const taskPrevFinished = new Map()
let taskTimer = null
let taskFetching = false
let taskFetchQueued = false

const activeTasks = computed(() => tasks.value.filter((task) => !task.finished))

function taskPercent(task) {
  const p = Number(task.percent)
  return Number.isFinite(p) && p > 0 ? Math.min(100, p) : 0
}

// 总大小未知（服务端没给 Content-Length）时 percent = -1：进度条用一段滑块做不定进度动画。
// ElProgress 的 indeterminate 只移动 left，宽度为 0 时不可见，所以这里给一个有宽度的值。
function taskBarPercent(task) {
  if (taskIndeterminate(task)) return 25
  return taskPercent(task)
}

function taskIndeterminate(task) {
  return Number(task.percent) < 0 && !task.paused
}

function taskStateText(task) {
  if (task.paused) return '已暂停'
  return task.state || '等待中'
}

function taskTagType(task) {
  if (task.paused) return 'info'
  return task.state === '下载中' ? 'primary' : 'info'
}

// 字节/秒 → 人类可读速度
function fmtSpeed(n) {
  const v = Number(n)
  if (!Number.isFinite(v) || v <= 0) return ''
  return `${fmtSize(v)}/s`
}

function taskMeta(task) {
  if (task.state === '排队') return '等待下载'
  if (task.paused) return '已暂停'
  const speed = fmtSpeed(task.speed)
  // 库管理器在联网 / 解压 / 安装阶段写 `状态|…`，优先显示，避免一直停在 0 B 像卡死。
  if (task.note && task.state === '下载中') {
    return task.bytes ? `${task.note} · ${fmtSize(task.bytes)}` : task.note
  }
  const p = Number(task.percent)
  const got = fmtSize(task.bytes)
  if (Number(task.total) > 0) {
    const pct = Number.isFinite(p) && p > 0 ? `${Math.round(Math.min(100, p))}%` : '0%'
    return speed ? `${got} / ${fmtSize(task.total)} · ${pct} · ${speed}` : `${got} / ${fmtSize(task.total)} · ${pct}`
  }
  if (task.state === '下载中') {
    if (!task.bytes) return speed ? `正在连接 · ${speed}` : '正在连接…'
    return speed ? `已下载 ${got} · ${speed}` : `已下载 ${got}`
  }
  return got
}

function startTaskTimer() {
  if (taskTimer) return
  taskTimer = setInterval(refreshTasks, 1200)
}

function stopTaskTimer() {
  if (!taskTimer) return
  clearInterval(taskTimer)
  taskTimer = null
}

// 任务结束后收尾：清掉卡片 loading，按结果提示；库列表刷新由 refreshTasks 统一触发。
function settlePending(task) {
  const info = pendingInstalls.get(task.id)
  if (!info) return
  pendingInstalls.delete(task.id)
  if (info.libName) {
    const next = { ...cloudInstalling.value }
    delete next[info.libName]
    cloudInstalling.value = next
  }
  if (task.state === '已完成') {
    const verb = info.update ? '已更新：' : info.cloud ? '已下载：' : '已安装：'
    ElMessage.success(verb + (info.title || task.name || ''))
  } else if (task.state === '失败') {
    const verb = info.update ? '更新失败：' : info.cloud ? '下载失败：' : '安装失败：'
    ElMessage.error(verb + (task.err || task.state))
  }
}

// 任务在后端队列里彻底消失（如服务重启）时，清掉卡片 loading，避免按钮一直转圈。
function dropPending(id, message) {
  const info = pendingInstalls.get(id)
  if (!info) return
  pendingInstalls.delete(id)
  if (info.libName) {
    const next = { ...cloudInstalling.value }
    delete next[info.libName]
    cloudInstalling.value = next
  }
  if (message) ElMessage.warning(message)
}

// 拉取队列：同步进度，检测「进行中 → 已完成」的转换并刷新本地库列表。
async function refreshTasks() {
  if (taskFetching) {
    // 已有请求在飞：记下这次调用，等当前请求结束后再补一次，避免刚排入的任务漏掉。
    taskFetchQueued = true
    return
  }
  taskFetching = true
  try {
    const d = await apiPost({ type: 'pkg_task_list' }, { timeout: 20000, noRetry: true })
    const list = Array.isArray(d?.tasks) ? d.tasks : []
    tasks.value = list
    let finishedAny = false
    const seen = new Set()
    for (const task of list) {
      seen.add(task.id)
      const was = taskPrevFinished.get(task.id)
      if (was === false && task.finished) finishedAny = true
      taskPrevFinished.set(task.id, !!task.finished)
      if (task.finished) settlePending(task)
    }
    // 本页发起、但已不在后端队列里的任务：后端重启会丢队列，不能让按钮永远转圈。
    const now = Date.now()
    for (const id of [...pendingInstalls.keys()]) {
      const info = pendingInstalls.get(id)
      if (seen.has(id) || now - (info?.since || 0) < 15000) continue
      dropPending(id, '下载任务已丢失，请重新发起')
    }
    if (finishedAny) await load()
    // 只要还有未完成任务或本页正等待结果，就保持轮询；单次请求失败不能把定时器停掉。
    if (activeTasks.value.length || pendingInstalls.size) startTaskTimer()
    else stopTaskTimer()
  } catch (e) {
    console.error('加载下载队列失败:', e)
    if (activeTasks.value.length || pendingInstalls.size) startTaskTimer()
  } finally {
    taskFetching = false
    if (taskFetchQueued) {
      taskFetchQueued = false
      refreshTasks()
    }
  }
}

async function install() {
  const v = (source.value || '').trim()
  if (!v) {
    ElMessage.warning('请填写 GitHub / Gitee 链接或仓库名')
    return
  }
  try {
    await ElMessageBox.confirm(
      '安装完成后会自动启动该插件：预加载并执行初始化，可能立即注册路由 / 面板事件。',
      '安装并自启动',
      { type: 'warning', confirmButtonText: '安装并启动', cancelButtonText: '取消' }
    )
  } catch {
    return
  }
  installing.value = true
  try {
    // 下载仓库可能超过默认 15 秒，单独放宽超时；安装不重试，避免重复拉取。
    const d = await apiPost(
      { type: 'pkg_install', data: { source: v } },
      { timeout: 180000, noRetry: true }
    )
    source.value = ''
    installVisible.value = false
    if (d?.queued) {
      pendingInstalls.set(d.queued, { title: v, since: Date.now() })
      // 先启动轮询：首次拉取失败也不会让任务永远停在「排队中」。
      startTaskTimer()
      await refreshTasks()
    } else {
      ElMessage.success('已安装：' + (d?.installed || v))
      await load()
    }
  } catch (e) {
    console.error('安装库失败:', e)
    ElMessage.error('安装失败：' + (e?.message || e))
  } finally {
    installing.value = false
  }
}

async function installCloud(lib) {
  const verb = lib.hasUpdate ? '更新' : lib.local ? '重新下载' : '下载'
  try {
    await ElMessageBox.confirm(
      `${verb}「${lib.title || lib.name}」后会自动启动该插件：预加载并执行初始化，可能立即注册路由 / 面板事件。`,
      `${verb}并自启动`,
      { type: 'warning', confirmButtonText: `${verb}并启动`, cancelButtonText: '取消' }
    )
  } catch {
    return
  }
  cloudInstalling.value = { ...cloudInstalling.value, [lib.name]: true }
  try {
    // 云库来源地址来自主仓 pkg-list.json 总目录（各自独立仓库）；装库接口会调 install 子命令。
    const d = await apiPost(
      { type: 'pkg_install', data: { source: lib.source } },
      { timeout: 180000, noRetry: true }
    )
    if (d?.queued) {
      pendingInstalls.set(d.queued, {
        title: lib.title || lib.name,
        libName: lib.name,
        cloud: true,
        update: !!lib.hasUpdate,
        since: Date.now(),
      })
      // 先启动轮询：首次拉取失败也不会让卡片按钮一直转圈。
      startTaskTimer()
      await refreshTasks()
    } else {
      ElMessage.success(`${verb}完成：` + (d?.installed || lib.title || lib.name))
      await load()
    }
  } catch (e) {
    const next = { ...cloudInstalling.value }
    delete next[lib.name]
    cloudInstalling.value = next
    console.error('下载云端库失败:', e)
    ElMessage.error(`${verb}失败：` + (e?.message || e))
  }
}

// 暂停 / 继续：后台对排队任务改标记，对运行中任务写暂停文件让库管理器原地等待。
async function toggleTaskPause(task) {
  taskBusy.value = { ...taskBusy.value, [task.id]: 'pause' }
  try {
    await apiPost(
      { type: 'pkg_task_pause', data: { id: task.id, paused: !task.paused } },
      { timeout: 20000, noRetry: true }
    )
    await refreshTasks()
  } catch (e) {
    ElMessage.error('操作失败：' + (e?.message || e))
  } finally {
    const next = { ...taskBusy.value }
    delete next[task.id]
    taskBusy.value = next
  }
}

async function cancelTask(task) {
  try {
    await ElMessageBox.confirm(`确定取消下载「${task.name || task.source}」？`, '取消下载', {
      type: 'warning',
    })
  } catch {
    return
  }
  taskBusy.value = { ...taskBusy.value, [task.id]: 'cancel' }
  try {
    await apiPost(
      { type: 'pkg_task_cancel', data: { id: task.id } },
      { timeout: 20000, noRetry: true }
    )
    await refreshTasks()
  } catch (e) {
    ElMessage.error('取消失败：' + (e?.message || e))
  } finally {
    const next = { ...taskBusy.value }
    delete next[task.id]
    taskBusy.value = next
  }
}

// 设置自启动：写勾选配置（下次启动生效），并让服务端立即在当前进程加载 / 关闭该插件。
async function setAutoStart(lib, enabled) {
  const name = lib?.name
  if (!name || autoStartBusy.value === name) return
  autoStartBusy.value = name
  try {
    const res = await apiPost({
      type: 'pkg_set_autostart',
      data: { name, enabled: !!enabled },
    })
    if (!res || res.status === 'error') {
      throw new Error(res?.error || '设置自启动失败')
    }
    libs.value = libs.value.map((item) =>
      item.name === name ? { ...item, autoStart: !!enabled } : item
    )
    const verb = enabled ? '已启用' : '已关闭'
    // immediate 为 false 表示配置已保存但运行期装卸失败（如库初始化报错），需明确提示重启。
    if (res.immediate === false) {
      ElMessage.warning(
        `${verb}自启动：${lib.title || name}（配置已保存，但当前进程未能即时生效，重启后生效）`
      )
    } else {
      ElMessage.success(`${verb}并即时生效：${lib.title || name}`)
    }
  } catch (e) {
    console.error('设置自启动失败:', e)
    ElMessage.error('设置自启动失败：' + (e?.message || e))
  } finally {
    autoStartBusy.value = ''
  }
}

async function remove(name) {
  try {
    await ElMessageBox.confirm(`确定删除插件「${name}」？该插件目录将被整包移除。`, '删除确认', {
      type: 'warning',
    })
  } catch {
    return
  }
  removing.value = name
  try {
    await apiPost({ type: 'pkg_remove', data: { name } })
    ElMessage.success('已删除：' + name)
    await load()
  } catch (e) {
    console.error('删除库失败:', e)
    ElMessage.error('删除失败：' + (e?.message || e))
  } finally {
    removing.value = ''
  }
}

// 过滤或追加卡片后，重新测量新增描述的行数。
watch([filteredLibs, expanded, visibleCount], async () => {
  await nextTick()
  measureDescriptions()
})

function onResize() {
  viewportWidth.value = window.innerWidth
  descHeights.value = {}
  measureDescriptions()
}

onMounted(() => {
  offCloudPush = onPush(onCloudPush)
  load()
  // 页面打开时先同步一次队列：可能有上一页发起的任务还在跑。
  // 定时器先开起来，首次同步失败也会继续重试，不会把页面卡在旧状态。
  startTaskTimer()
  refreshTasks()
  window.addEventListener('resize', onResize)
})

onUnmounted(() => {
  if (offCloudPush) offCloudPush()
  offCloudPush = null
  stopTaskTimer()
  loadMoreObserver?.disconnect()
  loadMoreObserver = null
  window.removeEventListener('resize', onResize)
})
</script>

<style scoped>
.package-manager {
  display: flex;
  flex-direction: column;
  gap: 16px;
  width: 100%;
  padding: 0;
  box-sizing: border-box;
}

/* 筛选、搜索与操作 */
.pm-controls {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: center;
  justify-content: space-between;
}

.pm-filters {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
  min-width: 0;
}

.pm-tabs {
  display: inline-flex;
  gap: 4px;
  max-width: 100%;
  padding: 4px;
  overflow-x: auto;
  background: var(--el-fill-color-light);
  border-radius: 12px;
}

/* 自启动状态过滤：与主分类标签区分，用描边样式的小一号标签 */
.pm-tabs-sub {
  background: transparent;
  border: 1px solid var(--el-border-color-light);
}

.pm-tabs-sub .pm-tab {
  padding: 5px 10px;
  font-size: 12px;
}

.pm-tab {
  display: inline-flex;
  gap: 6px;
  align-items: center;
  padding: 6px 12px;
  border: 0;
  border-radius: 9px;
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 13px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition:
    background 0.15s,
    color 0.15s,
    box-shadow 0.15s;
}

.pm-tab:hover {
  color: var(--el-text-color-primary);
}

.pm-tab.is-active {
  background: var(--el-bg-color-overlay);
  color: var(--el-color-primary);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.14);
}

.pm-tab-count {
  min-width: 18px;
  padding: 0 5px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--el-text-color-secondary) 15%, transparent);
  color: var(--el-text-color-secondary);
  font-size: 11px;
  line-height: 17px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}

.pm-tab.is-active .pm-tab-count {
  background: color-mix(in srgb, var(--el-color-primary) 14%, transparent);
  color: var(--el-color-primary);
}

.pm-controls-right {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: center;
}

.pm-controls-right :deep(.el-button:not(.is-circle)) {
  border-radius: 10px;
}

.search-input {
  width: 260px;
}

.search-input :deep(.el-input__wrapper) {
  border-radius: 10px;
}

.cloud-toggle {
  display: inline-flex;
  gap: 8px;
  align-items: center;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  white-space: nowrap;
  cursor: pointer;
  user-select: none;
}

/* 插件列表：分割线分行 */
.lib-list {
  display: flex;
  flex-direction: column;
  gap: 0;
}

.lib-row {
  display: flex;
  gap: 14px;
  align-items: flex-start;
  padding: 16px 10px;
  background: transparent;
  border: 0;
  border-bottom: 1px solid var(--el-border-color-lighter);
  border-radius: 0;
  animation: row-in 0.22s cubic-bezier(0.2, 0.7, 0.3, 1);
  transition: background 0.2s;
}

@keyframes row-in {
  from {
    opacity: 0;
    transform: translateY(4px);
  }

  to {
    opacity: 1;
    transform: translateY(0);
  }
}

.lib-row:hover {
  background: var(--el-fill-color-lighter);
}

.lib-avatar {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 50px;
  height: 50px;
  overflow: hidden;
  border-radius: 14px;
  background: linear-gradient(
    135deg,
    color-mix(in srgb, currentColor 18%, transparent),
    color-mix(in srgb, currentColor 8%, transparent)
  );
  box-shadow: inset 0 0 0 1px color-mix(in srgb, currentColor 18%, transparent);
  font-size: 21px;
  font-weight: 650;
  line-height: 1;
  user-select: none;
}

.lib-avatar.has-img {
  padding: 5px;
  background: var(--el-fill-color-light);
  box-shadow: inset 0 0 0 1px var(--el-border-color-lighter);
  box-sizing: border-box;
}

.lib-avatar-img {
  width: 100%;
  height: 100%;
  border-radius: 9px;
  object-fit: contain;
}

.tone-primary {
  color: var(--el-color-primary);
}

.tone-success {
  color: var(--el-color-success);
}

.tone-warning {
  color: var(--el-color-warning);
}

.tone-danger {
  color: var(--el-color-danger);
}

.tone-info {
  color: var(--el-color-info);
}

.lib-main {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
}

.lib-title-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 8px;
  align-items: center;
  min-width: 0;
}

.lib-name {
  margin: 0;
  overflow: hidden;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lib-version {
  flex-shrink: 0;
  padding: 1px 7px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--el-color-primary) 12%, transparent);
  color: var(--el-color-primary);
  font-size: 11px;
  font-weight: 600;
  line-height: 1.5;
  font-variant-numeric: tabular-nums;
}

.lib-badges {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
  align-items: center;
}

.pill {
  display: inline-flex;
  align-items: center;
  padding: 1px 8px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 500;
  line-height: 1.5;
  white-space: nowrap;
}

.pill-success {
  background: color-mix(in srgb, var(--el-color-success) 14%, transparent);
  color: var(--el-color-success);
}

.pill-warning {
  background: color-mix(in srgb, var(--el-color-warning) 14%, transparent);
  color: var(--el-color-warning);
}

.pill-info {
  background: color-mix(in srgb, var(--el-color-info) 14%, transparent);
  color: var(--el-color-info);
}

.pill-primary {
  background: color-mix(in srgb, var(--el-color-primary) 14%, transparent);
  color: var(--el-color-primary);
}

.pill-danger {
  background: color-mix(in srgb, var(--el-color-danger) 14%, transparent);
  color: var(--el-color-danger);
}

.lib-sub {
  display: flex;
  flex-wrap: wrap;
  gap: 5px 8px;
  align-items: center;
  min-width: 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.lib-author {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lib-sep {
  flex-shrink: 0;
  color: var(--el-border-color-dark);
}

.lib-dir {
  overflow: hidden;
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
  font-size: 11px;
  color: var(--el-text-color-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
  opacity: 0.85;
}

.meta-chip {
  padding: 1px 7px;
  border-radius: 6px;
  background: var(--el-fill-color-light);
  color: var(--el-text-color-secondary);
  font-size: 11px;
  line-height: 1.5;
  font-variant-numeric: tabular-nums;
}

.lib-desc-wrap {
  position: relative;
  display: flex;
  flex-direction: column;
  min-width: 0;
}

.lib-desc {
  max-height: 3.2em;
  margin: 0;
  overflow: hidden;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
  word-break: break-word;
  transform-origin: top;
  transition: max-height 0.4s cubic-bezier(0.22, 1, 0.36, 1);
}

.lib-desc.collapsible {
  cursor: pointer;
}

.lib-desc.expanded {
  max-height: none;
  animation: desc-elastic 0.55s cubic-bezier(0.34, 1.56, 0.64, 1);
}

@keyframes desc-elastic {
  0% {
    transform: scaleY(0.9);
  }

  45% {
    transform: scaleY(1.04);
  }

  70% {
    transform: scaleY(0.98);
  }

  100% {
    transform: scaleY(1);
  }
}

/* 描述末尾的三个点：收起时贴在文本右下角，展开后跟在文本后面 */
.lib-desc-more {
  position: absolute;
  right: 0;
  bottom: 0;
  display: inline-flex;
  gap: 3px;
  align-items: center;
  justify-content: center;
  height: 22px;
  padding: 0 8px;
  border: 0;
  border-radius: 999px;
  background: var(--el-fill-color-light);
  cursor: pointer;
  transition:
    background 0.2s,
    transform 0.25s cubic-bezier(0.34, 1.56, 0.64, 1);
}

.lib-desc-more span {
  width: 3px;
  height: 3px;
  border-radius: 50%;
  background: var(--el-text-color-secondary);
  transition:
    background 0.2s,
    transform 0.25s cubic-bezier(0.34, 1.56, 0.64, 1);
}

.lib-desc-more:hover {
  background: color-mix(in srgb, var(--el-color-primary) 14%, transparent);
  transform: scale(1.08);
}

.lib-desc-more:hover span {
  background: var(--el-color-primary);
}

.lib-desc-more.expanded {
  position: static;
  align-self: flex-end;
  margin-top: 2px;
}

.lib-desc-more.expanded span:nth-child(2) {
  transform: translateY(-2px);
}

.lib-desc-more.expanded span:nth-child(3) {
  transform: translateY(-1px);
}

.lib-desc :deep(p) {
  margin: 0;
}

.lib-desc :deep(p + p),
.lib-desc :deep(ul + p),
.lib-desc :deep(ol + p),
.lib-desc :deep(p + ul),
.lib-desc :deep(p + ol),
.lib-desc :deep(pre) {
  margin-top: 4px;
}

.lib-desc :deep(ul),
.lib-desc :deep(ol) {
  margin: 0;
  padding-left: 18px;
}

.lib-desc :deep(li) {
  margin: 0;
}

.lib-desc :deep(h1),
.lib-desc :deep(h2),
.lib-desc :deep(h3),
.lib-desc :deep(h4),
.lib-desc :deep(h5),
.lib-desc :deep(h6) {
  margin: 0;
  font-size: inherit;
  font-weight: 600;
}

.lib-desc :deep(a) {
  color: var(--el-color-primary);
  text-decoration: none;
}

.lib-desc :deep(a:hover) {
  text-decoration: underline;
}

.lib-desc :deep(code) {
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--el-fill-color);
  font-family: 'Menlo', 'Monaco', 'Consolas', monospace;
  font-size: 11px;
}

.lib-desc :deep(pre) {
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--el-fill-color-light);
  overflow-x: auto;
}

.lib-desc :deep(pre code) {
  padding: 0;
  background: transparent;
}

.lib-desc :deep(blockquote) {
  margin: 0;
  padding-left: 10px;
  border-left: 3px solid var(--el-border-color);
  color: var(--el-text-color-secondary);
}

.lib-desc :deep(img) {
  max-width: 100%;
}

.lib-warn {
  margin: -2px 0 0;
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-color-danger);
}



.lib-side {
  display: flex;
  flex-shrink: 0;
  flex-direction: column;
  gap: 8px;
  align-items: flex-end;
  justify-content: space-between;
  min-height: 100%;
  padding-left: 4px;
}

.lib-side-top,
.lib-side-bottom {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 10px;
  align-items: center;
  justify-content: flex-end;
}

.lib-side :deep(.el-button + .el-button) {
  margin-left: 0;
}

.lib-side-top :deep(.el-button:not(.is-circle)),
.lib-side-bottom :deep(.el-button:not(.is-circle)) {
  border-radius: 9px;
}

.autostart {
  display: inline-flex;
  gap: 6px;
  align-items: center;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  white-space: nowrap;
}

.lib-load-more {
  display: flex;
  gap: 8px;
  align-items: center;
  justify-content: center;
  padding: 14px;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  user-select: none;
  cursor: pointer;
}

/* 加载骨架 */
.sk-row {
  display: flex;
  gap: 14px;
  align-items: center;
  padding: 16px 10px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.sk-lines {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 8px;
}

.sk-block {
  display: block;
  border-radius: 6px;
  background: var(--el-fill-color);
  animation: sk-pulse 1.4s ease-in-out infinite;
}

.sk-avatar {
  flex-shrink: 0;
  width: 50px;
  height: 50px;
  border-radius: 14px;
}

.sk-line {
  width: 100%;
  height: 10px;
}

.sk-line.w30 {
  width: 30%;
}

.sk-line.w60 {
  width: 60%;
}

.sk-line.w45 {
  width: 45%;
}

.sk-pill {
  flex-shrink: 0;
  width: 72px;
  height: 28px;
  border-radius: 9px;
}

@keyframes sk-pulse {
  0%,
  100% {
    opacity: 1;
  }

  50% {
    opacity: 0.45;
  }
}

/* 空状态 */
.state-panel {
  display: flex;
  flex-direction: column;
  gap: 14px;
  align-items: center;
  justify-content: center;
  padding: 72px 24px;
  background: var(--el-bg-color);
  border: 1px dashed var(--el-border-color);
  border-radius: 14px;
  color: var(--el-text-color-secondary);
}

.state-icon {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 58px;
  height: 58px;
  border-radius: 50%;
  background: var(--el-fill-color-light);
  color: var(--el-text-color-secondary);
}

.state-text {
  display: flex;
  flex-direction: column;
  gap: 4px;
  align-items: center;
  text-align: center;
}

.state-text strong {
  font-size: 15px;
  color: var(--el-text-color-primary);
}

.state-text span {
  font-size: 12px;
  line-height: 1.6;
}

/* 下载队列 */
.queue-drawer :deep(.el-drawer__header) {
  margin-bottom: 0;
  padding: 16px 20px 12px;
}

.queue-drawer :deep(.el-drawer__body) {
  padding: 12px 20px 20px;
}

.queue-drawer-head {
  display: flex;
  gap: 10px;
  align-items: center;
  min-width: 0;
}

.queue-drawer-mark {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 34px;
  height: 34px;
  border-radius: 10px;
  background: color-mix(in srgb, var(--el-color-primary) 13%, transparent);
  color: var(--el-color-primary);
}

.queue-drawer-titles {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.detail-drawer-title {
  font-size: 15px;
  font-weight: 600;
  line-height: 1.4;
  color: var(--el-text-color-primary);
}

.queue-count {
  font-size: 11px;
  font-weight: 400;
  color: var(--el-text-color-secondary);
}

.queue-empty {
  display: flex;
  flex-direction: column;
  gap: 12px;
  align-items: center;
  justify-content: center;
  padding: 72px 24px;
  color: var(--el-text-color-secondary);
  font-size: 13px;
}

.queue-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.queue-item {
  display: flex;
  gap: 16px;
  align-items: center;
  padding: 12px 14px;
  background: var(--el-fill-color-lighter);
  border: 1px solid var(--el-border-color-extra-light);
  border-radius: 12px;
}

.queue-main {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 7px;
  min-width: 0;
}

.queue-line {
  display: flex;
  gap: 8px;
  align-items: center;
  min-width: 0;
}

.queue-name {
  overflow: hidden;
  font-size: 13px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.queue-main :deep(.el-progress-bar__outer) {
  background: var(--el-fill-color-dark);
}

.queue-meta {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  font-variant-numeric: tabular-nums;
}

.queue-ops {
  display: flex;
  flex-shrink: 0;
  gap: 4px;
  align-items: center;
}

.queue-ops :deep(.el-button + .el-button) {
  margin-left: 0;
}

/* 安装弹窗 */
.install-dialog {
  max-width: 92vw;
}

.install-dialog :deep(.el-dialog__header) {
  padding-bottom: 12px;
  margin-right: 0;
}

.install-dialog :deep(.el-dialog__body) {
  padding-top: 4px;
}

.dialog-head {
  display: flex;
  gap: 12px;
  align-items: center;
  padding-right: 28px;
}

.dialog-mark {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  border-radius: 12px;
  background: color-mix(in srgb, var(--el-color-primary) 13%, transparent);
  color: var(--el-color-primary);
}

.dialog-head-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.dialog-head-text strong {
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.dialog-head-text span {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.install-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.install-body :deep(.el-input__wrapper) {
  border-radius: 10px;
}

.install-tip-card {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  padding: 10px 12px;
  background: var(--el-fill-color-light);
  border-radius: 10px;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  line-height: 1.7;
}

.install-tip-card .el-icon {
  flex-shrink: 0;
  margin-top: 3px;
  color: var(--el-color-primary);
}

.install-tip-card p {
  margin: 0;
}

.install-tip-card code {
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--el-fill-color);
  font-family: 'Menlo', 'Monaco', 'Consolas', monospace;
  font-size: 11px;
}

@media (prefers-reduced-motion: reduce) {
  .lib-row {
    animation: none;
    transition: none;
  }

  .lib-desc,
  .lib-desc.expanded,
  .lib-desc-more,
  .lib-desc-more span {
    animation: none;
    transition: none;
  }

  .sk-block {
    animation: none;
  }
}

@media (max-width: 768px) {
  .package-manager {
    padding: 0;
  }

  .pm-controls-right {
    width: 100%;
  }

  .search-input {
    flex: 1 1 180px;
    width: auto;
  }

  .lib-row {
    flex-wrap: wrap;
  }

  .lib-side {
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    min-height: 0;
    padding: 10px 0 0;
    border-top: 1px solid var(--el-border-color-lighter);
  }

  .lib-side-bottom {
    justify-content: flex-start;
  }

  .queue-item {
    flex-direction: column;
    align-items: stretch;
    gap: 8px;
  }

  .queue-ops {
    justify-content: flex-end;
  }
}

@media (max-width: 480px) {
  .package-manager {
    padding: 0;
  }

  .pm-tabs {
    width: 100%;
  }

  .cloud-toggle {
    width: 100%;
  }
}
</style>
