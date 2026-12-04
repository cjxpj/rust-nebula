<template>
  <div class="package-manager">
    <!-- 概览 -->
    <section class="pm-hero">
      <div class="pm-hero-top">
        <div class="pm-hero-text">
          <h1 class="pm-title">扩展库</h1>
          <p class="pm-subtitle">管理本地词库，或从云端发现并安装新扩展</p>
        </div>
        <ElButton :icon="Refresh" :loading="loading" @click="load">刷新列表</ElButton>
      </div>
      <div class="pm-stats">
        <div class="stat-item">
          <span class="stat-value">{{ localCount }}</span>
          <span class="stat-label">本地已安装</span>
        </div>
        <span class="stat-divider"></span>
        <div class="stat-item">
          <span class="stat-value">{{ builtinCount }}</span>
          <span class="stat-label">内置库</span>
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

    <!-- 仓库安装 -->
    <section class="install-section">
      <span class="install-label">
        <ElIcon :size="15"><Link /></ElIcon>
        从仓库安装
      </span>
      <ElInput
        v-model="source"
        class="install-input"
        placeholder="GitHub / Gitee 链接或 owner/repo，如 cjxpj/rust-nebula（可加 #分支）"
        :disabled="installing"
        clearable
        @keyup.enter="install"
      >
        <template #prefix>
          <ElIcon><Link /></ElIcon>
        </template>
      </ElInput>
      <ElButton type="primary" :icon="Download" :loading="installing" @click="install">
        安装库
      </ElButton>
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
        <ElButton link :icon="Link" class="proxy-btn" @click="openProxy">加速设置</ElButton>
        <ElCheckbox v-model="showCloud">显示云端库</ElCheckbox>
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
            v-for="lib in pagedLibs"
            :key="lib.name"
            class="lib-card"
            role="button"
            tabindex="0"
            @click="openDetail(lib)"
            @keydown.enter="openDetail(lib)"
          >
            <div class="lib-card-top">
              <div class="lib-avatar" :class="`tone-${toneOf(lib.name)}`">
                {{ iconChar(lib) }}
              </div>
              <div class="lib-heading">
                <h3 class="lib-name">{{ lib.title || lib.name }}</h3>
                <code class="lib-dir">{{ lib.name }}</code>
              </div>
              <div class="lib-tags">
                <ElTag v-if="lib.builtin" size="small" type="success" effect="plain">内置</ElTag>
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
              <span class="meta-item">{{ lib.local ? fmtSize(lib.size) : '云端 · 未下载' }}</span>
              <span v-if="lib.count" class="meta-item">{{ lib.count }} 个文件</span>
            </div>

            <div class="lib-card-foot" @click.stop>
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
              <div class="foot-ops">
                <ElButton
                  v-if="lib.cloud"
                  link
                  size="small"
                  type="primary"
                  :icon="Download"
                  :loading="cloudInstalling === lib.name"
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
        </div>

        <div v-if="filteredLibs.length > pageSize" class="pager">
          <ElPagination
            v-model:current-page="page"
            v-model:page-size="pageSize"
            background
            layout="total, sizes, prev, pager, next"
            :total="filteredLibs.length"
            :page-sizes="[12, 24, 48, 96]"
          />
        </div>
      </template>
    </section>

    <!-- 详情抽屉 -->
    <ElDrawer v-model="detailVisible" :size="drawerSize" class="lib-detail">
      <template #header>
        <span class="detail-drawer-title">库详情</span>
      </template>
      <div v-if="detailLib" class="detail-body">
        <div class="detail-head">
          <div class="detail-avatar" :class="`tone-${toneOf(detailLib.name)}`">
            {{ iconChar(detailLib) }}
          </div>
          <div class="detail-heading">
            <h2>{{ detailLib.title || detailLib.name }}</h2>
            <code>{{ detailLib.name }}</code>
          </div>
        </div>

        <div class="detail-tags">
          <ElTag v-if="detailLib.builtin" size="small" type="success" effect="plain">内置</ElTag>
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
          <ElDescriptionsItem label="适配版本">{{ detailLib.adapt || '未声明' }}</ElDescriptionsItem>
          <ElDescriptionsItem label="来源">
            <span class="detail-source">{{ detailLib.source || '—' }}</span>
          </ElDescriptionsItem>
        </ElDescriptions>

        <div class="detail-actions">
          <ElButton
            :icon="Document"
            :disabled="!detailLib.docs"
            @click="openDocs(detailLib)"
          >
            查看文档
          </ElButton>
          <ElButton
            v-if="detailLib.cloud"
            type="primary"
            :icon="Download"
            :loading="cloudInstalling === detailLib.name"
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

    <!-- GitHub 加速设置 -->
    <ElDialog v-model="proxyVisible" title="GitHub 加速设置" width="480px" class="proxy-dialog">
      <div class="proxy-body">
        <p class="proxy-tip">
          国内直连 GitHub 可能很慢或超时。填写加速前缀后，云端库列表与文档请求会按
          <code>前缀 + 原地址</code> 拼接，例如 <code>https://gh-proxy.com/</code>；留空表示直连。
        </p>
        <ElInput
          v-model="proxyPrefix"
          placeholder="https://gh-proxy.com/"
          clearable
          :disabled="proxyLoading || proxySaving"
          @keyup.enter="saveProxy"
        >
          <template #prefix>
            <ElIcon><Link /></ElIcon>
          </template>
        </ElInput>
        <div class="proxy-presets">
          <span>常用：</span>
          <ElButton link size="small" @click="proxyPrefix = 'https://gh-proxy.com/'">
            gh-proxy.com
          </ElButton>
          <ElButton link size="small" @click="proxyPrefix = 'https://ghproxy.net/'">
            ghproxy.net
          </ElButton>
        </div>
        <p class="proxy-note">
          仅影响库管理里的 GitHub 请求；前缀需支持「前缀 + 完整地址」的代理方式（多数 gh
          加速服务都支持）。装库下载也会优先使用该前缀，失联时自动回退内置镜像。
        </p>
      </div>
      <template #footer>
        <ElButton :disabled="proxySaving" @click="proxyVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="proxySaving" @click="saveProxy">保存</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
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
} from '@element-plus/icons-vue'

const libs = ref([])
const cloudLibs = ref([])
const loading = ref(false)
const cloudLoading = ref(false)
const installing = ref(false)
const removing = ref('')
const cloudInstalling = ref('')
const source = ref('')
const expanded = ref({})
const overflowing = ref({})
const descEls = new Map()

// 云端库默认一起显示：本地库与 cloud-pkg 云端库共用这一张列表。
const showCloud = ref(true)
const keyword = ref('')
const category = ref('all')
const categories = [
  { label: '全部', value: 'all' },
  { label: '已安装', value: 'installed' },
  { label: '可下载', value: 'downloadable' },
  { label: '内置', value: 'builtin' },
]
const page = ref(1)
const pageSize = ref(12)

const proxyVisible = ref(false)
const proxyPrefix = ref('')
const proxyLoading = ref(false)
const proxySaving = ref(false)

const detailVisible = ref(false)
const detailLib = ref(null)
// 抽屉宽度：窄视口退成 92%，避免固定 460px 在手机上溢出。
const viewportWidth = ref(window.innerWidth)
const drawerSize = computed(() => (viewportWidth.value < 768 ? '92%' : '460px'))

const localCount = computed(() => libs.value.length)
const cloudCount = computed(() => cloudLibs.value.length)
const builtinCount = computed(() => libs.value.filter((lib) => lib.builtin).length)

// 本地库 + 云端库合并：同名视为同一个库（卡片取本地清单，再挂上云端标签与下载地址），
// 云端独有的库补在后面，等用户点「下载」。
const mergedLibs = computed(() => {
  const rows = libs.value.map((lib) => ({
    ...lib,
    local: true,
    cloud: false,
    docs: !!lib.docs,
  }))
  const byName = new Map(rows.map((row) => [row.name, row]))
  const extra = []
  for (const cloud of cloudLibs.value) {
    const hit = byName.get(cloud.name)
    if (hit) {
      hit.cloud = true
      hit.source = cloud.source
      if (!hit.desc) hit.desc = cloud.desc
      if (!hit.version) hit.version = cloud.version
      if (!hit.docs) hit.docs = !!cloud.docs
      continue
    }
    extra.push({
      name: cloud.name,
      title: cloud.title,
      version: cloud.version,
      desc: cloud.desc,
      source: cloud.source,
      builtin: false,
      local: false,
      cloud: true,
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
  else if (category.value === 'builtin') list = list.filter((lib) => lib.builtin)

  const kw = keyword.value.trim().toLowerCase()
  if (kw) {
    list = list.filter((lib) =>
      [lib.name, lib.title, lib.desc].some((v) => String(v || '').toLowerCase().includes(kw))
    )
  }
  return list
})

const pagedLibs = computed(() => {
  const start = (page.value - 1) * pageSize.value
  return filteredLibs.value.slice(start, start + pageSize.value)
})

const hasFilter = computed(
  () => !!keyword.value.trim() || category.value !== 'all' || !showCloud.value
)

const emptyTitle = computed(() => {
  if (keyword.value.trim()) return '没有找到匹配的库'
  if (category.value === 'downloadable') return '没有可下载的云端库'
  if (category.value === 'builtin') return '没有内置库'
  if (!showCloud.value) return '本地没有库'
  return '还没有可用库'
})

const emptyHint = computed(() => {
  if (keyword.value.trim()) return '换个关键词，或清除筛选条件再看看'
  if (category.value === 'downloadable') return '所有云端库都已下载到本地'
  if (!showCloud.value) return '勾选「显示云端库」看看能下载什么'
  return '可以从仓库安装一个库，或稍后刷新列表'
})

function clearFilters() {
  keyword.value = ''
  category.value = 'all'
  showCloud.value = true
}

// 切换过滤条件或每页条数后回到第一页；总数变少时把越界的页码收回来。
watch([showCloud, category, keyword, pageSize], () => {
  page.value = 1
})
watch(
  () => filteredLibs.value.length,
  (total) => {
    const maxPage = Math.max(1, Math.ceil(total / pageSize.value))
    if (page.value > maxPage) page.value = maxPage
  }
)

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
  if (lib.builtin) return '内置库'
  if (lib.local && lib.cloud) return '本地已安装 · 云端可更新'
  if (lib.local) return '本地已安装'
  return '云端 · 未下载'
}

// 加速设置：读写面板保存的 GitHub 加速前缀（仅库管理相关请求使用）。
async function openProxy() {
  proxyVisible.value = true
  proxyLoading.value = true
  try {
    const d = await apiPost({ type: 'pkg_proxy_get' }, { timeout: 20000, noRetry: true })
    proxyPrefix.value = d?.prefix || ''
  } catch (e) {
    console.error('读取加速设置失败:', e)
  } finally {
    proxyLoading.value = false
  }
}

async function saveProxy() {
  proxySaving.value = true
  try {
    const d = await apiPost({
      type: 'pkg_proxy_set',
      data: { prefix: proxyPrefix.value.trim() },
    }, { timeout: 20000, noRetry: true })
    proxyPrefix.value = d?.prefix || ''
    ElMessage.success(d?.enabled ? '已启用 GitHub 加速' : '已改为直连 GitHub')
    proxyVisible.value = false
    // 服务端已把云端缓存置为过期，重新拉一次即可看到新前缀下的结果。
    cloudLibs.value = []
    loadCloudLibs()
  } catch (e) {
    console.error('保存加速设置失败:', e)
    ElMessage.error('保存失败：' + (e?.message || e))
  } finally {
    proxySaving.value = false
  }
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

// 打开该库的文档目录：内置库在 crates/nebula-launcher/assets/pkg/，云端库在 cloud-pkg/。
function openDocs(lib) {
  if (!lib.docs) return
  const base = lib.cloud
    ? 'https://github.com/cjxpj/rust-nebula/tree/main/cloud-pkg/'
    : 'https://github.com/cjxpj/rust-nebula/tree/main/crates/nebula-launcher/assets/pkg/'
  window.open(base + encodeURIComponent(lib.name) + '/%E6%96%87%E6%A1%A3%E5%BA%93', '_blank')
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
  cloudLoading.value = true
  try {
    // 云端索引要经镜像访问 GitHub，最慢可能几十秒；不重试，避免多轮超时叠加。
    const c = await apiPost({ type: 'pkg_catalog' }, { timeout: 90000, noRetry: true })
    if (id !== cloudReqId) return
    cloudLibs.value = Array.isArray(c?.libs) ? c.libs : []
  } catch (e) {
    if (id !== cloudReqId) return
    // 老版面板词库没有 pkg_catalog，云端库区留空即可，不影响本地库管理。
    console.error('加载云端库列表失败:', e)
    cloudLibs.value = []
    ElMessage.warning('云端库列表获取失败，可检查网络或在「加速设置」里更换镜像')
  } finally {
    if (id === cloudReqId) {
      cloudLoading.value = false
      await nextTick()
      measureDescriptions()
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
    const name = d?.installed || v
    const target = d?.target ? ` → ${d.target}` : ''
    ElMessage.success('已安装：' + name + target)
    source.value = ''
    await load()
  } catch (e) {
    console.error('安装库失败:', e)
    ElMessage.error('安装失败：' + (e?.message || e))
  } finally {
    installing.value = false
  }
}

async function installCloud(lib) {
  cloudInstalling.value = lib.name
  try {
    // 云端库源码在 GitHub 仓库的 cloud-pkg/<库名> 子目录；装库接口会调 np install。
    const d = await apiPost(
      { type: 'pkg_install', data: { source: lib.source } },
      { timeout: 180000, noRetry: true }
    )
    ElMessage.success('已下载：' + (d?.installed || lib.title || lib.name))
    await load()
  } catch (e) {
    console.error('下载云端库失败:', e)
    ElMessage.error('下载失败：' + (e?.message || e))
  } finally {
    cloudInstalling.value = ''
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

// 翻页 / 过滤后卡片重建，重新测量描述行数。
watch([pagedLibs, expanded], async () => {
  await nextTick()
  measureDescriptions()
})

function onResize() {
  viewportWidth.value = window.innerWidth
  measureDescriptions()
}

onMounted(() => {
  load()
  window.addEventListener('resize', onResize)
})

onUnmounted(() => {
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

.pm-hero-top {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 18px;
}

.pm-title {
  margin: 0 0 4px;
  font-size: 22px;
  font-weight: 650;
  letter-spacing: 0.2px;
  color: var(--el-text-color-primary);
}

.pm-subtitle {
  margin: 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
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

/* 仓库安装 */
.install-section {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 14px 16px;
  margin-bottom: 16px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
}

.install-label {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--el-text-color-regular);
}

.install-input {
  flex: 1;
  min-width: 0;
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

.proxy-btn {
  font-size: 13px;
}

/* 库卡片 */
.lib-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
  gap: 16px;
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

.lib-tags {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 4px;
  max-width: 120px;
  flex-shrink: 0;
}

.lib-desc {
  display: -webkit-box;
  flex: 1;
  margin: 0;
  overflow: hidden;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
  word-break: break-all;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 3;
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

.pager {
  display: flex;
  justify-content: flex-end;
  margin-top: 18px;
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

/* GitHub 加速设置 */
.proxy-dialog {
  max-width: 92vw;
}

.proxy-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.proxy-tip {
  margin: 0;
  font-size: 13px;
  line-height: 1.7;
  color: var(--el-text-color-regular);
}

.proxy-tip code {
  padding: 1px 5px;
  background: var(--el-fill-color-light);
  border-radius: 4px;
  font-family: 'Menlo', 'Monaco', 'Consolas', monospace;
  font-size: 12px;
}

.proxy-presets {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.proxy-note {
  margin: 0;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-text-color-secondary);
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

  .install-section {
    flex-wrap: wrap;
  }

  .install-input {
    flex-basis: 100%;
    order: 1;
  }

  .search-input {
    width: 100%;
  }

  .lib-card-foot {
    flex-direction: column;
    align-items: flex-start;
  }
}

@media (max-width: 480px) {
  .package-manager {
    padding: 16px 12px 24px;
  }

  .pm-hero-top {
    flex-direction: column;
  }
}
</style>
