<template>
  <div class="package-manager">
    <!-- 顶部：标题 + 目录 + 计数 + 刷新 -->
    <div class="page-header">
      <div class="header-text">
        <h2 class="page-title">库管理</h2>
        <p class="page-desc">
          库 = 一组词库（<code>.n</code>）；系统内置库不落盘，本地同名文件 / 目录优先；从 GitHub
          安装的库落在 <code>{{ root || '…' }}</code>（与 <code>private/</code> 同级）<br />
          <code>np -g &lt;url&gt;</code> 安装到全局库目录，<code>np &lt;url&gt;</code> 安装到当前目录
        </p>
      </div>
      <ElButton :icon="Refresh" :loading="loading" @click="load">刷新</ElButton>
    </div>

    <!-- np 安装命令 -->
    <div class="install-bar">
      <ElInput
        v-model="command"
        class="install-input"
        placeholder="np -g owner/repo（全局）或 np owner/repo（当前目录），可加 #分支"
        :disabled="installing"
        clearable
        @keyup.enter="install"
      />
      <ElButton type="primary" :icon="Download" :loading="installing" @click="install">
        执行 np
      </ElButton>
    </div>

    <!-- 系统内置库 -->
    <div class="lib-section">
      <div class="section-head">
        <h3 class="section-title">系统内置</h3>
        <span class="section-hint">{{ builtinLibs.length }} 个 · 无需安装，不落盘</span>
      </div>
      <div v-if="loading && !libs.length" class="state-panel">
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载库列表…</span>
      </div>
      <div v-else class="lib-grid">
        <div v-for="lib in builtinLibs" :key="'builtin:' + lib.name" class="lib-card">
          <div class="lib-card-head">
            <div class="lib-title">
              <span class="lib-name">{{ lib.title || lib.name }}</span>
              <code class="lib-dir">{{ lib.name }}</code>
            </div>
            <div class="lib-tags">
              <ElTag size="small" type="success" effect="plain">内置</ElTag>
              <ElTag v-if="lib.version" size="small" type="info">v{{ lib.version }}</ElTag>
            </div>
          </div>

          <p class="lib-desc">{{ lib.desc || '暂无描述' }}</p>

          <div class="lib-foot">
            <span class="lib-size">需 $引入 · {{ lib.count }} 个词库</span>
            <span class="lib-size">库大小 {{ fmtSize(lib.size) }}</span>
          </div>
        </div>
      </div>
    </div>

    <!-- 已安装库 -->
    <div class="lib-section">
      <div class="section-head">
        <h3 class="section-title">已安装</h3>
        <span class="section-hint">{{ installedLibs.length }} 个 · 从 GitHub 拉入或手动放入 pkg/</span>
      </div>
      <div v-if="loading && !libs.length" class="state-panel">
        <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
        <span>正在加载库列表…</span>
      </div>
      <div v-else-if="!installedLibs.length" class="state-panel">
        <ElIcon :size="28"><Box /></ElIcon>
        <span>尚未安装全局库（在上方输入 np -g &lt;url&gt; 后执行）</span>
      </div>
      <div v-else class="lib-grid">
        <div v-for="lib in installedLibs" :key="lib.name" class="lib-card">
          <div class="lib-card-head">
            <div class="lib-title">
              <span class="lib-name">{{ lib.title || lib.name }}</span>
              <code class="lib-dir">{{ lib.name }}</code>
            </div>
            <ElTag v-if="lib.version" size="small" type="info">v{{ lib.version }}</ElTag>
          </div>

          <p class="lib-desc">{{ lib.desc || '暂无描述' }}</p>

          <div class="lib-foot">
            <span class="lib-size">库大小 {{ fmtSize(lib.size) }}</span>
            <ElButton type="danger" link :loading="removing === lib.name" @click="remove(lib.name)">
              删除
            </ElButton>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Box, Download } from '@element-plus/icons-vue'

const root = ref('')
const libs = ref([])
const loading = ref(false)
const installing = ref(false)
const removing = ref('')
const command = ref('')

// 系统内置库（不落盘）与已安装库分开展示
const builtinLibs = computed(() => libs.value.filter((l) => l.builtin))
const installedLibs = computed(() => libs.value.filter((l) => !l.builtin))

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
    root.value = d?.root || ''
    libs.value = Array.isArray(d?.libs) ? d.libs : []
  } catch (e) {
    console.error('加载库列表失败:', e)
    ElMessage.error('加载库列表失败：' + (e?.message || e))
    libs.value = []
  } finally {
    loading.value = false
  }
}

async function install() {
  const v = (command.value || '').trim()
  if (!v) {
    ElMessage.warning('请填写 np 命令')
    return
  }
  installing.value = true
  try {
    const d = await apiPost({ type: 'pkg_install', data: { command: v } })
    const name = d?.installed || v
    const target = d?.target ? ` → ${d.target}` : ''
    ElMessage.success('已安装：' + name + target)
    command.value = ''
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
    return // 用户取消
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

onMounted(load)
</script>

<style scoped>
.package-manager {
  width: 100%;
  padding: 32px;
  box-sizing: border-box;
}

/* ==================== 顶部 ==================== */
.page-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 20px;
}

.page-title {
  margin: 0 0 4px;
  font-size: 20px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.page-desc {
  margin: 0;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-secondary);
  word-break: break-all;
}

.page-desc code,
.lib-dir {
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
}

/* ==================== 拉入区 ==================== */
.install-bar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 16px;
}

.install-input {
  max-width: 520px;
}

/* ==================== 分区 ==================== */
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

/* ==================== 状态面板 ==================== */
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

/* ==================== 卡片列表 ==================== */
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

/* ==================== 响应式 ==================== */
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

  .page-title {
    font-size: 18px;
  }
}
</style>
