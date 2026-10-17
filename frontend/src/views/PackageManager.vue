<template>
  <div class="package-manager">
    <!-- 顶部：标题 + 目录 + 计数 + 刷新 -->
    <div class="page-header">
      <div class="header-text">
        <h2 class="page-title">库管理</h2>
        <p class="page-desc">
          库 = 一组词库（<code>.n</code>），全局库落在
          <code>{{ root || '…' }}</code>（与 <code>private/</code> 同级）；共 {{ libs.length }} 个<br />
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

    <!-- 加载中 -->
    <div v-if="loading && !libs.length" class="state-panel">
      <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
      <span>正在加载库列表…</span>
    </div>

    <!-- 空状态 -->
    <div v-else-if="!libs.length" class="state-panel">
      <ElIcon :size="28"><Box /></ElIcon>
      <span>尚未安装全局库（在上方输入 np -g &lt;url&gt; 后执行）</span>
    </div>

    <!-- 库列表 -->
    <ElTable v-else :data="libs" class="lib-table" size="small" border>
      <ElTableColumn label="库名" width="180">
        <template #default="{ row }">
          <code>{{ row.name }}</code>
        </template>
      </ElTableColumn>

      <ElTableColumn label="引入方式" min-width="300">
        <template #default="{ row }">
          <template v-if="row.entry">
            <code>$引入 {{ row.name }}$</code>
            <span class="muted">
              （目录优先：先当前词库同目录、再 package/；入口 {{ row.entry }}）
            </span>
          </template>
          <span v-else class="muted">缺少入口 main.n / index.n，无法按库名引入</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="词库文件" min-width="240">
        <template #default="{ row }">
          <template v-if="row.files && row.files.length">
            <code v-for="f in row.files" :key="f" class="file-item">{{ f }}</code>
          </template>
          <span v-else class="muted">（无 .n 文件）</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="文件数" width="90" align="center">
        <template #default="{ row }">{{ row.count ?? (row.files || []).length }}</template>
      </ElTableColumn>

      <ElTableColumn label="操作" width="100" align="center">
        <template #default="{ row }">
          <ElButton type="danger" link :loading="removing === row.name" @click="remove(row.name)">
            删除
          </ElButton>
        </template>
      </ElTableColumn>
    </ElTable>
  </div>
</template>

<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Box, Download } from '@element-plus/icons-vue'

const root = ref('')
const libs = ref([])
const loading = ref(false)
const installing = ref(false)
const removing = ref('')
const command = ref('')

async function load() {
  loading.value = true
  try {
    const d = await apiPost({ type: 'package_list' })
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
    const d = await apiPost({ type: 'package_install', data: { command: v } })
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
    await apiPost({ type: 'package_remove', data: { name } })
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
.lib-table code {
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

/* ==================== 列表 ==================== */
.lib-table {
  width: 100%;
}

.file-item {
  display: inline-block;
  margin: 0 8px 4px 0;
  font-size: 12px;
}

.muted {
  font-size: 12px;
  color: var(--el-text-color-placeholder);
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
