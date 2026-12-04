<template>
  <div class="package-manager">
    <div class="page-header">
      <ElButton :icon="Refresh" :loading="loading" @click="load">刷新</ElButton>
    </div>

    <div class="install-bar">
      <ElInput
        v-model="source"
        class="install-input"
        placeholder="GitHub / Gitee 链接或 owner/repo，如 cjxpj/rust-nebula（可加 #分支）"
        :disabled="installing"
        clearable
        @keyup.enter="install"
      />
      <ElButton type="primary" :icon="Download" :loading="installing" @click="install">
        安装库
      </ElButton>
    </div>

    <div class="lib-section">
      <div class="section-head">
        <h3 class="section-title">库管理</h3>
        <span class="section-hint">
          {{ visibleLibs.length }} 个 · 本地 {{ localCount }} · 云端 {{ cloudCount }}
        </span>
        <div class="section-actions">
          <ElCheckbox v-model="showCloud">显示云端库</ElCheckbox>
        </div>
      </div>
      <div v-if="loading && !libs.length" class="state-panel">
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载库列表…</span>
      </div>
      <div v-else-if="!visibleLibs.length" class="state-panel">
        <ElIcon :size="28"><Box /></ElIcon>
        <span>{{ showCloud ? '还没有可用库' : '本地没有库（勾选「显示云端库」看看能下载什么）' }}</span>
      </div>
      <template v-else>
        <div class="lib-grid">
          <div v-for="lib in pagedLibs" :key="lib.name" class="lib-card">
            <div class="lib-card-head">
              <!-- 勾选状态 = 本地已存在（云端库下载过也算本地） -->
              <ElCheckbox
                class="lib-check"
                :model-value="lib.local"
                disabled
                :title="lib.local ? '已下载到本地' : '未下载'"
              />
              <div class="lib-title">
                <span class="lib-name">{{ lib.title || lib.name }}</span>
                <code class="lib-dir">{{ lib.name }}</code>
              </div>
              <div class="lib-tags">
                <ElTag v-if="lib.builtin" size="small" type="success" effect="plain">内置</ElTag>
                <ElTag v-if="lib.cloud" size="small" type="warning" effect="plain" :title="lib.source">
                  云端
                </ElTag>
                <ElTag v-if="lib.version" size="small" type="info">v{{ lib.version }}</ElTag>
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
              @click="toggleDesc(lib.name)"
            >
              {{ lib.desc || '暂无描述' }}
            </p>
            <p v-if="lib.warn" class="lib-warn">{{ lib.warn }}</p>
            <button
              v-if="overflowing[lib.name]"
              type="button"
              class="lib-desc-toggle"
              @click="toggleDesc(lib.name)"
            >
              {{ isExpanded(lib.name) ? '收起' : '展开' }}
            </button>

            <div class="lib-foot">
              <span class="lib-size">
                {{ lib.local ? fmtSize(lib.size) : '云端 · 未下载' }}
              </span>
              <div class="lib-ops">
                <ElButton
                  link
                  :icon="Document"
                  :disabled="!lib.docs"
                  :title="lib.docs ? '在 GitHub 打开该库的文档目录' : '该库没有文档'"
                  @click="openDocs(lib)"
                >
                  查看文档
                </ElButton>
                <ElButton
                  v-if="lib.cloud"
                  link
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
                  type="danger"
                  :loading="removing === lib.name"
                  @click="remove(lib.name)"
                >
                  删除
                </ElButton>
              </div>
            </div>
          </div>
        </div>

        <div v-if="visibleLibs.length > pageSize" class="pager">
          <ElPagination
            v-model:current-page="page"
            v-model:page-size="pageSize"
            background
            layout="total, sizes, prev, pager, next"
            :total="visibleLibs.length"
            :page-sizes="[12, 24, 48, 96]"
          />
        </div>
      </template>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Box, Download, Document } from '@element-plus/icons-vue'

const libs = ref([])
const cloudLibs = ref([])
const loading = ref(false)
const installing = ref(false)
const removing = ref('')
const cloudInstalling = ref('')
const source = ref('')
const expanded = ref({})
const overflowing = ref({})
const descEls = new Map()

// 云端库默认一起显示：本地库与 cloud-pkg 云端库共用这一张列表。
const showCloud = ref(true)
const page = ref(1)
const pageSize = ref(12)

const localCount = computed(() => libs.value.length)
const cloudCount = computed(() => cloudLibs.value.length)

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

const visibleLibs = computed(() =>
  showCloud.value ? mergedLibs.value : mergedLibs.value.filter((lib) => lib.local)
)

const pagedLibs = computed(() => {
  const start = (page.value - 1) * pageSize.value
  return visibleLibs.value.slice(start, start + pageSize.value)
})

// 切换过滤条件或每页条数后回到第一页；总数变少时把越界的页码收回来。
watch([showCloud, pageSize], () => {
  page.value = 1
})
watch(
  () => visibleLibs.value.length,
  (total) => {
    const maxPage = Math.max(1, Math.ceil(total / pageSize.value))
    if (page.value > maxPage) page.value = maxPage
  }
)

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

async function load() {
  loading.value = true
  try {
    const d = await apiPost({ type: 'pkg_list' })
    libs.value = Array.isArray(d?.libs) ? d.libs : []
  } catch (e) {
    console.error('加载库列表失败:', e)
    ElMessage.error('加载库列表失败：' + (e?.message || e))
    libs.value = []
  }
  try {
    const c = await apiPost({ type: 'pkg_catalog' })
    cloudLibs.value = Array.isArray(c?.libs) ? c.libs : []
  } catch (e) {
    // 老版面板词库没有 pkg_catalog，云端库区留空即可，不影响本地库管理。
    console.error('加载云端库列表失败:', e)
    cloudLibs.value = []
  } finally {
    loading.value = false
  }
  await nextTick()
  measureDescriptions()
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

onMounted(() => {
  load()
  window.addEventListener('resize', measureDescriptions)
})

onUnmounted(() => {
  window.removeEventListener('resize', measureDescriptions)
})
</script>

<style scoped>
.package-manager {
  width: 100%;
  padding: 32px;
  box-sizing: border-box;
}

.page-header {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  margin-bottom: 12px;
}

.lib-dir {
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
}

.install-bar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 16px;
}

.install-input {
  max-width: 520px;
}

.lib-section {
  margin-bottom: 28px;
}

.section-head {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 12px;
}

.section-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.section-hint {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.section-actions {
  margin-left: auto;
}

.state-panel {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 80px 24px;
  color: var(--el-text-color-secondary);
  background: var(--el-bg-color);
  border: 1px dashed var(--el-border-color);
  border-radius: 12px;
}

.lib-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
  gap: 16px;
}

.lib-card {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 16px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-light);
  border-radius: 12px;
  transition:
    border-color 0.2s,
    box-shadow 0.2s;
}

.lib-card:hover {
  border-color: var(--el-border-color);
  box-shadow: var(--el-box-shadow-light);
}

.lib-card-head {
  display: flex;
  align-items: flex-start;
  gap: 8px;
}

.lib-check {
  height: 20px;
  margin-right: 0;
}

.lib-tags {
  display: flex;
  flex-shrink: 0;
  gap: 4px;
  margin-left: auto;
}

.lib-title {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.lib-name {
  overflow: hidden;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lib-dir {
  overflow: hidden;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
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
  margin: 6px 0 0;
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-color-danger);
}

.lib-desc-toggle {
  align-self: flex-start;
  margin-top: -4px;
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

.lib-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px solid var(--el-border-color-lighter);
}

.lib-size {
  flex-shrink: 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.lib-ops {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
  gap: 4px 10px;
}

.lib-ops :deep(.el-button + .el-button) {
  margin-left: 0;
}

.pager {
  display: flex;
  justify-content: flex-end;
  margin-top: 16px;
}

@media (max-width: 768px) {
  .package-manager {
    padding: 16px;
  }

  .install-bar {
    flex-direction: column;
    align-items: stretch;
  }

  .install-input {
    max-width: none;
  }

  .lib-foot {
    flex-direction: column;
    align-items: flex-start;
  }

  .lib-ops {
    justify-content: flex-start;
  }
}

@media (max-width: 480px) {
  .package-manager {
    padding: 12px;
  }
}
</style>
