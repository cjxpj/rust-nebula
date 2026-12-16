<template>
  <div class="package-manager">
    <!-- 概览 -->
    <section class="pm-hero">
      <div class="pm-stats">
        <div class="stat-item">
          <span class="stat-value">{{ localCount }}</span>
          <span class="stat-label">本地已安装</span>
        </div>
        <span class="stat-divider"></span>
        <div class="stat-item">
          <span class="stat-value">
            <ElIcon v-if="cloudLoading" class="is-loading stat-spinner" :size="15">
              <Loading />
            </ElIcon>
            <template v-else>{{ cloudCount }}</template>
          </span>
          <span class="stat-label">云端可选</span>
        </div>
        <span class="stat-divider"></span>
        <div class="stat-item">
          <span class="stat-value" :class="{ 'is-warn': warnCount }">{{ warnCount }}</span>
          <span class="stat-label">需关注</span>
        </div>
      </div>
    </section>

    <!-- 搜索与筛选 -->
    <section class="pm-toolbar">
      <ElInput v-model="keyword" class="search-input" placeholder="搜索库名称或描述…" clearable>
        <template #prefix>
          <ElIcon><Search /></ElIcon>
        </template>
      </ElInput>
      <ElSegmented v-model="category" :options="categories" class="category-seg" />
      <div class="toolbar-right">
        <ElBadge
          :value="activeTasks.length"
          :hidden="!activeTasks.length"
          :max="99"
          class="queue-trigger"
        >
          <ElButton :icon="Download" @click="queueVisible = true">下载队列</ElButton>
        </ElBadge>
        <ElButton :icon="Download" @click="installVisible = true">安装库</ElButton>
        <ElCheckbox v-model="showCloud">显示云端库</ElCheckbox>
        <ElButton :icon="Refresh" :loading="loading" @click="load">刷新列表</ElButton>
      </div>
    </section>

    <!-- 库列表 -->
    <section class="pm-content">
      <div v-if="loading && !libs.length" class="state-panel">
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载库列表…</span>
      </div>
      <div
        v-else-if="!filteredLibs.length && cloudLoading && category === 'downloadable'"
        class="state-panel"
      >
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载云端库…</span>
      </div>
      <div v-else-if="!filteredLibs.length" class="state-panel">
        <ElIcon :size="30"><Box /></ElIcon>
        <div class="state-text">
          <strong>{{ emptyTitle }}</strong>
          <span>{{ emptyHint }}</span>
        </div>
        <ElButton v-if="hasFilter" link type="primary" @click="clearFilters">清除筛选</ElButton>
      </div>
      <template v-else>
        <div class="lib-grid">
          <article
            v-for="lib in visibleLibs"
            :key="lib.name"
            class="lib-card"
            role="button"
            tabindex="0"
            @click="openDetail(lib)"
            @keydown.enter="openDetail(lib)"
          >
            <div class="lib-card-top">
              <div class="lib-avatar" :class="`tone-${toneOf(lib.name)}`">
                <img
                  v-if="lib.icon"
                  :src="lib.icon"
                  class="lib-avatar-img"
                  :alt="lib.title || lib.name"
                  @error="lib.icon = ''"
                />
                <template v-else>{{ iconChar(lib) }}</template>
              </div>
              <div class="lib-heading">
                <h3 class="lib-name">{{ lib.title || lib.name }}</h3>
                <span v-if="lib.author" class="lib-author">{{ lib.author }}</span>
              </div>
              <div class="lib-card-side">
                <ElCheckbox
                  v-if="lib.local"
                  class="autostart-check"
                  :model-value="!!lib.autoStart"
                  :disabled="autoStartBusy === lib.name"
                  title="下次启动应用时自动引入并执行该库"
                  @click.stop
                  @change="(val) => setAutoStart(lib, val)"
                >
                  自启动
                </ElCheckbox>
                <div class="lib-tags">
                  <ElTag v-if="lib.local" size="small" type="success" effect="plain">已安装</ElTag>
                  <ElTag
                    v-if="lib.local && lib.autoUpdate"
                    size="small"
                    type="primary"
                    effect="plain"
                    title="nebula.ini 已开启启动自动检测更新"
                  >
                    自动更新
                  </ElTag>
                  <ElTag v-if="lib.builtin" size="small" type="info" effect="plain">内置</ElTag>
                  <ElTag
                    v-if="lib.cloud"
                    size="small"
                    type="warning"
                    effect="plain"
                    :title="lib.source"
                  >
                    云端
                  </ElTag>
                  <ElTag
                    v-if="lib.warn"
                    size="small"
                    type="danger"
                    effect="plain"
                    :title="lib.warn"
                  >
                    适配警告
                  </ElTag>
                </div>
              </div>
            </div>

            <p
              :ref="(el) => setDescEl(lib.name, el)"
              class="lib-desc"
              :class="{ expanded: isExpanded(lib.name), collapsible: overflowing[lib.name] }"
              :title="lib.desc || '暂无描述'"
              @click.stop="toggleDesc(lib.name)"
            >
              {{ lib.desc || '暂无描述' }}
            </p>
            <p v-if="lib.warn" class="lib-warn">{{ lib.warn }}</p>
            <button
              v-if="overflowing[lib.name]"
              type="button"
              class="lib-desc-toggle"
              @click.stop="toggleDesc(lib.name)"
            >
              {{ isExpanded(lib.name) ? '收起' : '展开' }}
            </button>

            <div class="lib-card-meta">
              <span v-if="lib.version" class="meta-item">v{{ lib.version }}</span>
              <code class="meta-item lib-dir">{{ lib.name }}</code>
              <span v-if="lib.local" class="meta-item">{{ fmtSize(lib.size) }}</span>
              <span v-if="lib.count" class="meta-item">{{ lib.count }} 个文件</span>
              <span v-if="lib.updated" class="meta-item" :title="`更新时间：${fmtTime(lib.updated)}`">
                {{ fmtTime(lib.updated) }}
              </span>
            </div>

            <div class="lib-card-foot" @click.stop>
              <div class="foot-left">
                <ElButton
                  link
                  size="small"
                  :icon="Document"
                  :disabled="!lib.docs"
                  :title="lib.docs ? '查看该库的文档' : '该库没有文档'"
                  @click="openDocs(lib)"
                >
                  文档
                </ElButton>
              </div>
              <div class="foot-ops">
                <ElButton
                  v-if="lib.local && lib.config"
                  link
                  size="small"
                  :icon="Setting"
                  :loading="configOpening === lib.name"
                  @click="openConfig(lib)"
                >
                  打开配置
                </ElButton>
                <ElButton
                  v-if="lib.cloud"
                  link
                  size="small"
                  type="primary"
                  :icon="Download"
                  :loading="!!cloudInstalling[lib.name]"
                  @click="installCloud(lib)"
                >
                  {{ lib.local ? '重新下载' : '下载' }}
                </ElButton>
                <ElButton
                  v-if="lib.local && !lib.builtin"
                  link
                  size="small"
                  type="danger"
                  :icon="Delete"
                  :loading="removing === lib.name"
                  @click="remove(lib.name)"
                >
                  删除
                </ElButton>
              </div>
            </div>
          </article>
          <!-- 懒加载哨兵：进入视口后追加下一批卡片 -->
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
        <span class="detail-drawer-title">下载队列</span>
        <span v-if="activeTasks.length" class="queue-count">{{ activeTasks.length }} 个任务</span>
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
        <ElIcon :size="30"><Download /></ElIcon>
        <span>暂无下载任务</span>
      </div>
    </ElDrawer>

    <!-- 详情抽屉 -->
    <ElDrawer v-model="detailVisible" :size="drawerSize" class="lib-detail">
      <template #header>
        <span class="detail-drawer-title">库详情</span>
      </template>
      <div v-if="detailLib" class="detail-body">
        <div class="detail-head">
          <div class="detail-avatar" :class="`tone-${toneOf(detailLib.name)}`">
            <img
              v-if="detailLib.icon"
              :src="detailLib.icon"
              class="lib-avatar-img"
              :alt="detailLib.title || detailLib.name"
              @error="detailLib.icon = ''"
            />
            <template v-else>{{ iconChar(detailLib) }}</template>
          </div>
          <div class="detail-heading">
            <h2>{{ detailLib.title || detailLib.name }}</h2>
            <code>{{ detailLib.name }}</code>
          </div>
        </div>

        <div class="detail-tags">
          <ElTag v-if="detailLib.local" size="small" type="success" effect="plain">已安装</ElTag>
          <ElTag
            v-if="detailLib.local && detailLib.autoUpdate"
            size="small"
            type="primary"
            effect="plain"
          >
            自动更新
          </ElTag>
          <ElTag v-if="detailLib.builtin" size="small" type="info" effect="plain">内置</ElTag>
          <ElTag v-if="detailLib.cloud" size="small" type="warning" effect="plain">云端</ElTag>
          <ElTag v-if="detailLib.version" size="small" type="info">v{{ detailLib.version }}</ElTag>
        </div>

        <p class="detail-desc">{{ detailLib.desc || '暂无描述' }}</p>
        <div v-if="detailLib.warn" class="detail-warn">
          <ElIcon :size="15"><Warning /></ElIcon>
          <span>{{ detailLib.warn }}</span>
        </div>

        <ElDescriptions :column="1" border label-width="88px" class="detail-meta">
          <ElDescriptionsItem label="状态">{{ statusText(detailLib) }}</ElDescriptionsItem>
          <ElDescriptionsItem label="占用空间">
            {{ detailLib.local ? fmtSize(detailLib.size) : '未下载' }}
          </ElDescriptionsItem>
          <ElDescriptionsItem label="词库文件">{{ detailLib.count ?? '—' }}</ElDescriptionsItem>
          <ElDescriptionsItem label="更新时间">{{ fmtTime(detailLib.updated) }}</ElDescriptionsItem>
          <ElDescriptionsItem label="适配版本">{{ detailLib.adapt || '未声明' }}</ElDescriptionsItem>
          <ElDescriptionsItem label="来源">
            <span class="detail-source">{{ detailLib.source || '—' }}</span>
          </ElDescriptionsItem>
        </ElDescriptions>

        <div class="detail-actions">
          <ElCheckbox
            v-if="detailLib.local"
            class="autostart-check"
            :model-value="!!detailLib.autoStart"
            :disabled="autoStartBusy === detailLib.name"
            title="下次启动应用时自动引入并执行该库"
            @change="(val) => setAutoStart(detailLib, val)"
          >
            自启动
          </ElCheckbox>
          <ElButton
            :icon="Document"
            :disabled="!detailLib.docs"
            @click="openDocs(detailLib)"
          >
            查看文档
          </ElButton>
          <ElButton
            v-if="detailLib.local && detailLib.config"
            :icon="Setting"
            :loading="configOpening === detailLib.name"
            @click="openConfig(detailLib)"
          >
            打开配置
          </ElButton>
          <ElButton
            v-if="detailLib.cloud"
            type="primary"
            :icon="Download"
            :loading="!!cloudInstalling[detailLib.name]"
            @click="installCloud(detailLib)"
          >
            {{ detailLib.local ? '重新下载' : '下载库' }}
          </ElButton>
          <ElButton
            v-if="detailLib.local && !detailLib.builtin"
            type="danger"
            :icon="Delete"
            :loading="removing === detailLib.name"
            @click="remove(detailLib.name)"
          >
            删除库
          </ElButton>
        </div>
      </div>
    </ElDrawer>

    <!-- 仓库安装 -->
    <ElDialog v-model="installVisible" title="从仓库安装" width="480px" class="install-dialog">
      <div class="install-body">
        <p class="install-tip">
          填写 GitHub / Gitee 仓库链接或 owner/repo，可加 #分支 指定版本。
        </p>
        <ElInput
          v-model="source"
          placeholder="GitHub / Gitee 链接或 owner/repo，如 cjxpj/rust-nebula（可加 #分支）"
          :disabled="installing"
          clearable
          @keyup.enter="install"
        >
          <template #prefix>
            <ElIcon><Link /></ElIcon>
          </template>
        </ElInput>
      </div>
      <template #footer>
        <ElButton :disabled="installing" @click="installVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="installing" @click="install">安装库</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick, inject } from 'vue'
import { apiPost } from '@/api.js'
import {
  Refresh,
  Loading,
  Box,
  Download,
  Document,
  Search,
  Delete,
  Link,
  Warning,
  Setting,
  VideoPause,
  VideoPlay,
  Close,
} from '@element-plus/icons-vue'

// 打开配置：HomeView 提供，把 pkg_open_config 返回的 page 信息登记后打开标签页。
const openConfigPage = inject('openConfigPage', null)
// 打开标签页：库文档随库下载到 pkg/<库>/文档库/，直接用面板的 doc-lib 标签读本地文档。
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
const configOpening = ref('')
const tasks = ref([])
const taskBusy = ref({})
const source = ref('')
const expanded = ref({})
const overflowing = ref({})
const descEls = new Map()

// 云端库默认一起显示：本地库与索引里的云端库共用这一张列表。
const showCloud = ref(true)
const keyword = ref('')
const category = ref('all')
const categories = [
  { label: '全部', value: 'all' },
  { label: '已安装', value: 'installed' },
  { label: '可下载', value: 'downloadable' },
  { label: '自启动', value: 'autostart' },
]
const detailVisible = ref(false)
const detailLib = ref(null)
const queueVisible = ref(false)
// 抽屉宽度：窄视口退成 92%，避免固定 460px 在手机上溢出。
const viewportWidth = ref(window.innerWidth)
const drawerSize = computed(() => (viewportWidth.value < 768 ? '92%' : '460px'))
const queueDrawerSize = computed(() => (viewportWidth.value < 768 ? '92%' : '380px'))

// 本地库全部都要展示（含随启动器发布的内置库）：内置库不可删除，但同样算「已安装」。
// 过滤掉内置库会让 pkg/ 里只剩内置库时整个列表变空，看起来就像已安装库消失了。
const localCount = computed(() => libs.value.length)
const cloudCount = computed(() => cloudLibs.value.length)

// 本地库 + 云端库合并：同名视为同一个库（卡片取本地清单，再挂上云端标签与下载地址），
// 云端独有的库补在后面，等用户点「下载」。
const mergedLibs = computed(() => {
  const builtinNames = new Set(
    libs.value.filter((lib) => lib.builtin).map((lib) => lib.name)
  )
  const rows = libs.value.map((lib) => ({
    ...lib,
    local: true,
    cloud: false,
    autoStart: !!lib.autoStart,
    docs: !!lib.docs,
  }))
  const byName = new Map(rows.map((row) => [row.name, row]))
  const extra = []
  for (const cloud of cloudLibs.value) {
    // 内置库即使出现在云端清单里，也不作为「可下载」项展示。
    if (builtinNames.has(cloud.name)) continue
    const hit = byName.get(cloud.name)
    if (hit) {
      hit.cloud = true
      hit.source = cloud.source
      if (!hit.desc) hit.desc = cloud.desc
      if (!hit.icon) hit.icon = cloud.icon
      if (!hit.author) hit.author = cloud.author
      if (!hit.version) hit.version = cloud.version
      if (!hit.docs) hit.docs = !!cloud.docs
      continue
    }
    extra.push({
      name: cloud.name,
      title: cloud.title,
      author: cloud.author,
      version: cloud.version,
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
    })
  }
  return [...rows, ...extra]
})

const warnCount = computed(() => mergedLibs.value.filter((lib) => lib.warn).length)

// 先按「显示云端库 / 分类」筛，再按关键词过滤名称、目录名与描述。
const filteredLibs = computed(() => {
  let list = showCloud.value ? mergedLibs.value : mergedLibs.value.filter((lib) => lib.local)
  if (category.value === 'installed') list = list.filter((lib) => lib.local)
  else if (category.value === 'downloadable') list = list.filter((lib) => lib.cloud && !lib.local)
  else if (category.value === 'autostart') list = list.filter((lib) => lib.local && lib.autoStart)

  const kw = keyword.value.trim().toLowerCase()
  if (kw) {
    list = list.filter((lib) =>
      [lib.name, lib.title, lib.desc].some((v) => String(v || '').toLowerCase().includes(kw))
    )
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
watch([keyword, category, showCloud], () => {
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
  () => !!keyword.value.trim() || category.value !== 'all' || !showCloud.value
)

const emptyTitle = computed(() => {
  if (keyword.value.trim()) return '没有找到匹配的库'
  if (category.value === 'downloadable') return '没有可下载的云端库'
  if (category.value === 'autostart') return '没有启用自启动的库'
  if (!showCloud.value) return '本地没有库'
  return '还没有可用库'
})

const emptyHint = computed(() => {
  if (keyword.value.trim()) return '换个关键词，或清除筛选条件再看看'
  if (category.value === 'downloadable') return '所有云端库都已下载到本地'
  if (category.value === 'autostart') return '在本地库卡片上勾选「自启动」即可启用'
  if (!showCloud.value) return '勾选「显示云端库」看看能下载什么'
  return '可以从仓库安装一个库，或稍后刷新列表'
})

function clearFilters() {
  keyword.value = ''
  category.value = 'all'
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

function statusText(lib) {
  if (lib.builtin) return '内置库 · 随启动器发布，不可删除'
  if (lib.local && lib.cloud) return '本地已安装 · 云端可更新'
  if (lib.local) return '本地已安装'
  return '云端 · 未下载'
}

function openDetail(lib) {
  detailLib.value = lib
  detailVisible.value = true
}

// 记录每张卡片描述节点，用于判断是否真的超过三行。
function setDescEl(name, el) {
  if (el) descEls.set(name, el)
  else descEls.delete(name)
}

function isExpanded(name) {
  return !!expanded.value[name]
}

// 只有被折叠的长描述才允许点击展开 / 收起。
function toggleDesc(name) {
  if (!overflowing.value[name]) return
  expanded.value = { ...expanded.value, [name]: !expanded.value[name] }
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

// 打开该库的文档：库文档随库一起下载到 pkg/<库>/文档库/，用面板的 doc-lib 标签页直接读本地文档。
function openDocs(lib) {
  if (!lib.docs) return
  if (navigate) navigate('doc-lib:' + lib.name)
}

// 本地库优先：pkg_list 一返回就结束整页 loading，云端库改为后台异步加载。
// 云端索引要访问 GitHub，慢或限流时不能把本地库一起堵在加载态里。
async function load() {
  loading.value = true
  try {
    const d = await apiPost({ type: 'pkg_list' })
    libs.value = Array.isArray(d?.libs) ? d.libs : []
  } catch (e) {
    console.error('加载库列表失败:', e)
    ElMessage.error('加载库列表失败：' + (e?.message || e))
    libs.value = []
  } finally {
    loading.value = false
  }
  await nextTick()
  measureDescriptions()
  loadCloudLibs()
}

// 云端库独立加载：失败只影响云端区，本地库照常可用。
// 连续刷新时用请求序号丢弃过期响应，避免旧结果盖掉新结果。
let cloudReqId = 0
async function loadCloudLibs() {
  const id = ++cloudReqId
  // 已有本地缓存时直接展示，不占位加载；请求在后台刷新即可。
  if (!cloudLibs.value.length) cloudLoading.value = true
  try {
    // 云端索引要访问 GitHub，最慢可能几十秒；不重试，避免多轮超时叠加。
    const c = await apiPost({ type: 'pkg_catalog' }, { timeout: 90000, noRetry: true })
    if (id !== cloudReqId) return
    const list = Array.isArray(c?.libs) ? c.libs : []
    cloudLibs.value = list
    writeCloudCache(list)
  } catch (e) {
    if (id !== cloudReqId) return
    // 老版面板词库没有 pkg_catalog，云端库区留空即可，不影响本地库管理。
    console.error('加载云端库列表失败:', e)
    // 保留上次缓存，只提示刷新失败，避免网络抖动把已有列表清空。
    if (!cloudLibs.value.length) ElMessage.warning('云端库列表获取失败，请检查网络后重试')
  } finally {
    if (id === cloudReqId) {
      cloudLoading.value = false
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
    ElMessage.success((info.cloud ? '已下载：' : '已安装：') + (info.title || task.name || ''))
  } else if (task.state === '失败') {
    ElMessage.error((info.cloud ? '下载失败：' : '安装失败：') + (task.err || task.state))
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
  cloudInstalling.value = { ...cloudInstalling.value, [lib.name]: true }
  try {
    // 云库来源地址来自主仓 pkg-index.json 总目录（各自独立仓库）；装库接口会调 install 子命令。
    const d = await apiPost(
      { type: 'pkg_install', data: { source: lib.source } },
      { timeout: 180000, noRetry: true }
    )
    if (d?.queued) {
      pendingInstalls.set(d.queued, {
        title: lib.title || lib.name,
        libName: lib.name,
        cloud: true,
        since: Date.now(),
      })
      // 先启动轮询：首次拉取失败也不会让卡片按钮一直转圈。
      startTaskTimer()
      await refreshTasks()
    } else {
      ElMessage.success('已下载：' + (d?.installed || lib.title || lib.name))
      await load()
    }
  } catch (e) {
    const next = { ...cloudInstalling.value }
    delete next[lib.name]
    cloudInstalling.value = next
    console.error('下载云端库失败:', e)
    ElMessage.error('下载失败：' + (e?.message || e))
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

// 设置自启动：改写库的 nebula.ini，下次启动时由引擎自动引入执行。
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
    if (detailLib.value && detailLib.value.name === name) {
      detailLib.value = { ...detailLib.value, autoStart: !!enabled }
    }
    ElMessage.success((enabled ? '已启用自启动：' : '已关闭自启动：') + (lib.title || name))
  } catch (e) {
    console.error('设置自启动失败:', e)
    ElMessage.error('设置自启动失败：' + (e?.message || e))
  } finally {
    autoStartBusy.value = ''
  }
}

// 打开配置：按需执行该库的 入口/配置.n；云库不再需要启动时主动引入并注入菜单。
async function openConfig(lib) {
  if (!lib?.config || !lib.local) return
  configOpening.value = lib.name
  try {
    const res = await apiPost(
      { type: 'pkg_open_config', data: { name: lib.name } },
      { timeout: 30000, noRetry: true }
    )
    if (!res || res.status === 'error') {
      throw new Error(res?.error || '配置入口执行失败')
    }
    if (!openConfigPage || !openConfigPage(res)) {
      throw new Error('无法打开配置页')
    }
    detailVisible.value = false
  } catch (e) {
    ElMessage.error('打开配置失败：' + (e?.message || e))
  } finally {
    configOpening.value = ''
  }
}

async function remove(name) {
  try {
    await ElMessageBox.confirm(`确定删除库「${name}」？该库目录将被整包移除。`, '删除确认', {
      type: 'warning',
    })
  } catch {
    return
  }
  removing.value = name
  try {
    await apiPost({ type: 'pkg_remove', data: { name } })
    ElMessage.success('已删除：' + name)
    detailVisible.value = false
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
  measureDescriptions()
}

onMounted(() => {
  load()
  // 页面打开时先同步一次队列：可能有上一页发起的任务还在跑。
  // 定时器先开起来，首次同步失败也会继续重试，不会把页面卡在旧状态。
  startTaskTimer()
  refreshTasks()
  window.addEventListener('resize', onResize)
})

onUnmounted(() => {
  stopTaskTimer()
  loadMoreObserver?.disconnect()
  loadMoreObserver = null
  window.removeEventListener('resize', onResize)
})
</script>

<style scoped>
.package-manager {
  width: 100%;
  padding: 28px 32px 40px;
  box-sizing: border-box;
}

/* 概览 */
.pm-hero {
  margin-bottom: 20px;
}

.pm-stats {
  display: flex;
  align-items: center;
  gap: 24px;
  padding: 14px 20px;
  background: var(--el-fill-color-lighter);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
}

.stat-item {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 72px;
}

.stat-value {
  display: flex;
  align-items: center;
  gap: 6px;
  min-height: 24px;
  font-size: 20px;
  font-weight: 650;
  line-height: 1.2;
  color: var(--el-text-color-primary);
  font-variant-numeric: tabular-nums;
}

.stat-spinner {
  color: var(--el-text-color-secondary);
}

.stat-value.is-warn {
  color: var(--el-color-danger);
}

.stat-label {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.stat-divider {
  width: 1px;
  height: 28px;
  background: var(--el-border-color-light);
}

/* 搜索与筛选 */
.pm-toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 16px;
}

.search-input {
  width: 280px;
  flex-shrink: 0;
}

.category-seg {
  flex-shrink: 0;
}

.toolbar-right {
  display: flex;
  align-items: center;
  gap: 14px;
  margin-left: auto;
  flex-shrink: 0;
}

/* 下载队列 */
.queue-drawer :deep(.el-drawer__header) {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 0;
  padding: 18px 20px 12px;
}

.queue-drawer :deep(.el-drawer__body) {
  padding: 12px 20px 20px;
}

.queue-empty {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 72px 24px;
  color: var(--el-text-color-secondary);
  font-size: 13px;
}

.queue-count {
  font-size: 12px;
  font-weight: 400;
  color: var(--el-text-color-secondary);
}

.queue-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.queue-item {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 10px 12px;
  background: var(--el-fill-color-lighter);
  border-radius: 10px;
}

.queue-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.queue-line {
  display: flex;
  align-items: center;
  gap: 8px;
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

.queue-meta {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  font-variant-numeric: tabular-nums;
}

.queue-ops {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
}

.queue-ops :deep(.el-button + .el-button) {
  margin-left: 0;
}

/* 库卡片 */
.lib-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
  gap: 16px;
}

.lib-load-more {
  grid-column: 1 / -1;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 16px;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  user-select: none;
  cursor: pointer;
}

.lib-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-height: 210px;
  padding: 18px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-light);
  border-radius: 14px;
  cursor: pointer;
  transition:
    border-color 0.2s,
    box-shadow 0.2s,
    transform 0.2s;
}

.lib-card:hover,
.lib-card:focus-visible {
  border-color: var(--el-border-color-dark);
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.16);
  transform: translateY(-2px);
  outline: none;
}

.lib-card-top {
  display: flex;
  align-items: flex-start;
  gap: 12px;
}

.lib-avatar,
.detail-avatar {
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 42px;
  height: 42px;
  overflow: hidden;
  border-radius: 10px;
  background: color-mix(in srgb, currentColor 14%, transparent);
  font-size: 19px;
  font-weight: 650;
  line-height: 1;
  user-select: none;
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

.lib-heading {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  flex: 1;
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

.lib-dir,
.detail-heading code {
  overflow: hidden;
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lib-author {
  overflow: hidden;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lib-card-side {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 6px;
  flex-shrink: 0;
}

.lib-tags {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 4px;
  max-width: 120px;
}

.lib-desc {
  display: -webkit-box;
  flex: 1;
  margin: 0;
  overflow: hidden;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
  white-space: pre-line;
  word-break: break-all;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 3;
}

.lib-avatar-img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}

.lib-desc.collapsible {
  cursor: pointer;
}

.lib-desc.expanded {
  display: block;
  overflow: visible;
  -webkit-line-clamp: unset;
}

.lib-warn {
  margin: -4px 0 0;
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-color-danger);
}

.lib-desc-toggle {
  align-self: flex-start;
  margin-top: -6px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--el-color-primary);
  font-size: 12px;
  cursor: pointer;
}

.lib-desc-toggle:hover {
  opacity: 0.8;
}

.lib-card-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.meta-item + .meta-item::before {
  content: '·';
  margin-right: 8px;
  color: var(--el-border-color-dark);
}

.lib-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px solid var(--el-border-color-lighter);
}

.foot-left {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}

.autostart-check {
  height: auto;
}

.foot-ops {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
  gap: 4px 10px;
}

.foot-ops :deep(.el-button + .el-button),
.lib-card-foot :deep(.el-button + .el-button) {
  margin-left: 0;
}

.state-panel {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 72px 24px;
  color: var(--el-text-color-secondary);
  background: var(--el-bg-color);
  border: 1px dashed var(--el-border-color);
  border-radius: 12px;
}

.state-text {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  text-align: center;
}

.state-text strong {
  font-size: 14px;
  color: var(--el-text-color-regular);
}

.state-text span {
  font-size: 12px;
}

/* 详情抽屉 */
.detail-drawer-title {
  font-size: 15px;
  font-weight: 600;
}

.lib-detail :deep(.el-drawer__body) {
  padding: 0 24px 24px;
}

.detail-body {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.detail-head {
  display: flex;
  align-items: center;
  gap: 14px;
}

.detail-avatar {
  width: 56px;
  height: 56px;
  border-radius: 12px;
  font-size: 24px;
}

.detail-heading {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.detail-heading h2 {
  margin: 0;
  overflow: hidden;
  font-size: 17px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.detail-tags {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.detail-desc {
  margin: 0;
  font-size: 13px;
  line-height: 1.75;
  color: var(--el-text-color-regular);
  white-space: pre-wrap;
  word-break: break-word;
}

.detail-warn {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 10px 12px;
  color: var(--el-color-danger);
  background: var(--el-color-danger-light-9);
  border-radius: 8px;
  font-size: 12px;
  line-height: 1.6;
}

.detail-warn .el-icon {
  flex-shrink: 0;
  margin-top: 1px;
}

.detail-source {
  word-break: break-all;
}

.detail-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  padding-top: 4px;
}

/* 安装弹窗 */
.install-dialog {
  max-width: 92vw;
}

.install-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.install-tip {
  margin: 0;
  font-size: 13px;
  line-height: 1.7;
  color: var(--el-text-color-regular);
}

@media (max-width: 900px) {
  .pm-toolbar {
    flex-wrap: wrap;
  }

  .toolbar-right {
    margin-left: 0;
  }
}

@media (max-width: 768px) {
  .package-manager {
    padding: 20px 16px 32px;
  }

  .pm-stats {
    flex-wrap: wrap;
    gap: 16px;
  }

  .search-input {
    width: 100%;
  }

  .lib-card-foot {
    flex-direction: column;
    align-items: flex-start;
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
    padding: 16px 12px 24px;
  }
}
</style>
