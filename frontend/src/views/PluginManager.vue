<template>
  <div class="plugin-manager">
    <!-- 顶部：标题 + 统计 + 刷新 -->
    <div class="page-header">
      <div class="header-text">
        <h2 class="page-title">插件管理</h2>
        <p class="page-desc">
          当前已加载 {{ plugins.length }} 个插件（编译期内嵌，按依赖拓扑序加载）
        </p>
      </div>
      <ElButton :icon="Refresh" :loading="loading" @click="loadPlugins">刷新</ElButton>
    </div>

    <!-- 加载中 -->
    <div v-if="loading && !plugins.length" class="state-panel">
      <ElIcon class="is-loading" :size="28"><Loading /></ElIcon>
      <span>正在加载插件列表…</span>
    </div>

    <!-- 空状态 -->
    <div v-else-if="!plugins.length" class="state-panel">
      <ElIcon :size="28"><Box /></ElIcon>
      <span>暂无已加载的插件</span>
    </div>

    <!-- 插件卡片网格 -->
    <div v-else class="plugins-grid">
      <div v-for="plugin in plugins" :key="plugin.name" class="plugin-card">
        <div class="card-head">
          <div class="card-icon-box">
            <ElIcon :size="22"><Grid /></ElIcon>
          </div>
          <div class="card-head-text">
            <span class="plugin-name">{{ plugin.name }}</span>
            <ElTag size="small" effect="plain" class="plugin-version">{{ plugin.version }}</ElTag>
          </div>
        </div>

        <p class="plugin-desc">{{ plugin.description || '无描述' }}</p>

        <div class="plugin-deps">
          <span class="deps-label">依赖</span>
          <template v-if="plugin.dependencies && plugin.dependencies.length">
            <ElTag
              v-for="dep in plugin.dependencies"
              :key="dep"
              size="small"
              type="info"
              effect="plain"
            >
              {{ dep }}
            </ElTag>
          </template>
          <span v-else class="deps-empty">无</span>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Box, Grid } from '@element-plus/icons-vue'

const plugins = ref([])
const loading = ref(false)

async function loadPlugins() {
  loading.value = true
  try {
    const data = await apiPost({ type: 'list_plugins' })
    plugins.value = Array.isArray(data?.plugins) ? data.plugins : []
  } catch (e) {
    console.error('加载插件列表失败:', e)
    ElMessage.error('加载插件列表失败')
    plugins.value = []
  } finally {
    loading.value = false
  }
}

onMounted(loadPlugins)
</script>

<style scoped>
.plugin-manager {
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
  margin-bottom: 24px;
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

/* ==================== 卡片网格 ==================== */
.plugins-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
  gap: 16px;
}

.plugin-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 20px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
  transition: all 0.25s cubic-bezier(0.4, 0, 0.2, 1);
}

.plugin-card:hover {
  border-color: var(--el-color-primary-light-5);
  transform: translateY(-3px);
  box-shadow: 0 8px 25px rgba(0, 0, 0, 0.08);
}

.card-head {
  display: flex;
  align-items: center;
  gap: 12px;
}

.card-icon-box {
  flex-shrink: 0;
  width: 44px;
  height: 44px;
  border-radius: 12px;
  display: flex;
  align-items: center;
  justify-content: center;
  background: linear-gradient(135deg, #e3f0fd 0%, #d0e4f7 100%);
  color: var(--el-color-primary);
}

.card-head-text {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.plugin-name {
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
  word-break: break-all;
}

.plugin-version {
  flex-shrink: 0;
}

.plugin-desc {
  margin: 0;
  font-size: 13px;
  line-height: 1.5;
  color: var(--el-text-color-secondary);
  word-break: break-word;
}

.plugin-deps {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.deps-label {
  font-size: 12px;
  color: var(--el-text-color-placeholder);
}

.deps-empty {
  font-size: 12px;
  color: var(--el-text-color-placeholder);
}

/* ==================== 响应式 ==================== */
@media (max-width: 768px) {
  .plugin-manager {
    padding: 16px;
  }

  .plugins-grid {
    grid-template-columns: 1fr;
    gap: 12px;
  }
}

@media (max-width: 480px) {
  .plugin-manager {
    padding: 12px;
  }

  .page-title {
    font-size: 18px;
  }
}
</style>
