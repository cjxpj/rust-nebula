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
        <h3 class="section-title">全部库</h3>
        <span class="section-hint">
          {{ allLibs.length }} 个 · 内置 {{ builtinLibs.length }} · 已安装 {{ installedLibs.length }}
        </span>
      </div>
      <div v-if="loading && !libs.length" class="state-panel">
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载库列表…</span>
      </div>
      <div v-else-if="!libs.length" class="state-panel">
        <ElIcon :size="28"><Box /></ElIcon>
        <span>还没有可用库</span>
      </div>
      <div v-else class="lib-grid">
        <div v-for="lib in allLibs" :key="lib.name" class="lib-card">
          <div class="lib-card-head">
            <div class="lib-title">
              <span class="lib-name">{{ lib.title || lib.name }}</span>
              <code class="lib-dir">{{ lib.name }}</code>
            </div>
            <div class="lib-tags">
              <ElTag v-if="lib.builtin" size="small" type="success" effect="plain">内置</ElTag>
              <ElTag v-if="lib.version" size="small" type="info">v{{ lib.version }}</ElTag>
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
          <button
            v-if="overflowing[lib.name]"
            type="button"
            class="lib-desc-toggle"
            @click="toggleDesc(lib.name)"
          >
            {{ isExpanded(lib.name) ? '收起' : '展开' }}
          </button>

          <div class="lib-foot">
            <span class="lib-size">{{ fmtSize(lib.size) }}</span>
            <ElButton
              v-if="!lib.builtin"
              type="danger"
              link
              :loading="removing === lib.name"
              @click="remove(lib.name)"
            >
              删除
            </ElButton>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, onMounted, onUnmounted, nextTick } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Box, Download } from '@element-plus/icons-vue'

const libs = ref([])
const loading = ref(false)
const installing = ref(false)
const removing = ref('')
const source = ref('')
const expanded = ref({})
const overflowing = ref({})
const descEls = new Map()

const builtinLibs = computed(() => libs.value.filter((l) => l.builtin))
const installedLibs = computed(() => libs.value.filter((l) => !l.builtin))
const allLibs = computed(() => [...builtinLibs.value, ...installedLibs.value])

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
  align-items: baseline;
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
  justify-content: space-between;
  gap: 8px;
}

.lib-tags {
  display: flex;
  flex-shrink: 0;
  gap: 4px;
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
  padding-top: 10px;
  border-top: 1px solid var(--el-border-color-lighter);
}

.lib-size {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* 内置库卡片只有大小一项，靠右显示。 */
.lib-foot > .lib-size:only-child {
  margin-left: auto;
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
}

@media (max-width: 480px) {
  .package-manager {
    padding: 12px;
  }
}
</style>
