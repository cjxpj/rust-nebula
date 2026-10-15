<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const loading = ref(false)
const loadFailed = ref(false)
const list = ref([])

async function loadList() {
  loading.value = true
  loadFailed.value = false
  try {
    const data = await apiPost({ type: 'get_websocket' })
    list.value = data.list || []
  } catch (e) {
    console.error('获取 WebSocket 监听列表失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 WebSocket 监听列表失败')
  } finally {
    loading.value = false
  }
}

async function closeWs(row) {
  try {
    await ElMessageBox.confirm(`确定关闭 ${row.addr} 吗？`, '关闭 WebSocket', {
      confirmButtonText: '关闭',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }

  try {
    await apiPost({ type: 'close_websocket', data: { addr: row.addr } })
    ElMessage.success('已关闭')
    await loadList()
  } catch (e) {
    console.error('关闭 WebSocket 失败:', e)
    ElMessage.error('关闭 WebSocket 失败')
  }
}

onMounted(loadList)
</script>

<template>
  <div class="page" v-loading="loading">
    <ElEmpty
      v-if="!loadFailed && list.length === 0"
      description="暂无正在监听的 WebSocket"
    />
    <!-- 移动端：多列表格改卡片，避免横向滚动 -->
    <template v-else-if="isMobile">
      <div v-if="list.length" class="card-list">
        <div v-for="row in list" :key="row.addr" class="info-card">
          <div class="info-card-head">
            <span class="info-card-title mono">{{ row.addr }}</span>
            <ElTag :type="row.open ? 'success' : 'info'" size="small">
              {{ row.open ? '监听中' : '已停止' }}
            </ElTag>
          </div>
          <div class="info-row">
            <span class="info-row-label">所属服务器</span>
            <span class="info-row-value">{{ row.server_addr || '-' }}</span>
          </div>
          <div class="info-row">
            <span class="info-row-label">跨域</span>
            <span class="info-row-value">{{ row.cors ? '开启' : '关闭' }}</span>
          </div>
          <div v-if="row.closable" class="info-card-actions">
            <ElButton type="danger" size="small" link @click="closeWs(row)">关闭</ElButton>
          </div>
        </div>
      </div>
      <div v-else class="card-empty">暂无正在监听的 WebSocket</div>
    </template>
    <ElTable
      v-else
      :data="list"
      :size="isMobile ? 'small' : 'default'"
      empty-text="暂无正在监听的 WebSocket"
    >
      <ElTableColumn prop="addr" label="访问路径" min-width="160" />
      <ElTableColumn label="所属服务器" min-width="140">
        <template #default="{ row }">
          <span>{{ row.server_addr || '-' }}</span>
        </template>
      </ElTableColumn>
      <ElTableColumn label="跨域" :width="isMobile ? 80 : 120">
        <template #default="{ row }">
          <ElTag :type="row.cors ? 'success' : 'info'" size="small">
            {{ row.cors ? '开启' : '关闭' }}
          </ElTag>
        </template>
      </ElTableColumn>
      <ElTableColumn label="状态" :width="isMobile ? 80 : 120">
        <template #default="{ row }">
          <ElTag :type="row.open ? 'success' : 'info'" size="small">
            {{ row.open ? '监听中' : '已停止' }}
          </ElTag>
        </template>
      </ElTableColumn>
      <ElTableColumn label="操作" :width="isMobile ? 90 : 130" align="center">
        <template #default="{ row }">
          <ElButton v-if="row.closable" type="danger" size="small" link @click="closeWs(row)">
            关闭
          </ElButton>
          <span v-else class="muted">-</span>
        </template>
      </ElTableColumn>
    </ElTable>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

.page-header {
  margin-bottom: 24px;
}

.page-title {
  margin: 0 0 4px;
  font-size: 22px;
  font-weight: 700;
  color: var(--el-text-color-primary);
  letter-spacing: -0.3px;
}

.page-subtitle {
  margin: 0;
  font-size: 14px;
  color: var(--el-text-color-secondary);
}

.muted {
  color: var(--el-text-color-disabled);
}

/* 移动端卡片列表（多列表格的窄屏替代） */
.card-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.info-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px;
  background: var(--el-fill-color-lighter);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
}

.info-card-head {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.info-card-title {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  word-break: break-all;
}

.mono {
  font-family: 'SFMono-Regular', Consolas, 'Liberation Mono', Menlo, monospace;
}

.info-row {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  font-size: 12px;
  line-height: 1.6;
}

.info-row-label {
  flex-shrink: 0;
  color: var(--el-text-color-secondary);
}

.info-row-value {
  flex: 1;
  min-width: 0;
  color: var(--el-text-color-regular);
  word-break: break-all;
}

.info-card-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  padding-top: 4px;
}

.card-empty {
  padding: 24px 0;
  text-align: center;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  .page-title {
    font-size: 18px;
  }
}

@media (max-width: 480px) {
  .page-header {
    margin-bottom: 16px;
  }

  .page-title {
    font-size: 16px;
  }

  .page-subtitle {
    font-size: 12px;
  }
}
</style>
