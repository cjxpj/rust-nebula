<script setup>
import { ref, reactive, computed, watch, onMounted, onBeforeUnmount, nextTick } from 'vue'
import { ArrowLeft, Refresh, CaretRight, Grid, Document } from '@element-plus/icons-vue'
import { apiPost } from '@/api.js'
import MonacoEditor from '@/components/MonacoEditor.vue'
import { useMobile } from '@/composables/useMobile.js'

const props = defineProps({
  path: { type: String, default: '' },
  // 内嵌模式：作为标签页内容渲染，不铺满 body、不显示「返回」按钮。
  // 是否 Teleport 决定组件挂载位置：标签页体系里必须留在编辑区内部，
  // 否则切换标签只是 v-show 隐藏，浮层却仍然盖在别的标签上。
  embedded: { type: Boolean, default: false },
})
const emit = defineEmits(['close', 'dirty-change'])
const { isMobile } = useMobile()

const tables = ref([])
const tablesLoading = ref(false)
const currentTable = ref('')
const currentType = ref('table')
const currentSchema = ref('')

const sqlText = ref('')
const running = ref(false)

const columns = ref([])
const rows = ref([])
const resultError = ref('')
const execInfo = ref('')
const totalRows = ref(null)
const editableTable = ref('')
const pagedMode = ref(false)

const page = ref(1)
const pageSize = ref(100)
let prevPage = 1
let prevPageSize = 100

const pending = reactive(new Map())
const editingCell = ref('')
const saving = ref(false)
const editInputRef = ref(null)

const pendingSize = computed(() => pending.size)

// 待保存的单元格改动要上报给宿主：内嵌进标签页后，关闭标签 / 关闭其他 / 全部关闭
// 都靠这个标记决定要不要弹「有未保存修改」的确认。
watch(pendingSize, (n) => emit('dirty-change', n > 0))
const editable = computed(() => editableTable.value !== '')
const resultTitle = computed(() => editableTable.value || currentTable.value)

// ================= 自动刷新（实时查看） =================
// 面板和机器人是两个进程，共用同一个 sqlite 文件：外部写入后必须重新查一次才看得到。
// 这里按固定节奏静默重查当前表，手动 SQL 模式不动（避免覆盖用户输入的语句）。
const AUTO_REFRESH_MS = 3000
const AUTO_REFRESH_KEY = 'nebula_db_auto_refresh'
const autoRefresh = ref(localStorage.getItem(AUTO_REFRESH_KEY) !== '0')
let autoTimer = null
let autoRefreshing = false

function toggleAutoRefresh() {
  autoRefresh.value = !autoRefresh.value
  localStorage.setItem(AUTO_REFRESH_KEY, autoRefresh.value ? '1' : '0')
  ElMessage.success(autoRefresh.value ? '已开启自动刷新（每 3 秒）' : '已关闭自动刷新')
}

// 表是否支持单元格编辑：普通表的 rowid 可定位行，视图 / WITHOUT ROWID 表不行。
function tableEditable(name) {
  const meta = tables.value.find((t) => t.name === name)
  return !!(meta && meta.editable)
}

// 浏览 SQL：可编辑表带上 rowid，单元格修改据此定位行。
function browseSql(name, limit, offset) {
  const cols = tableEditable(name) ? 'rowid AS "_nbid", *' : '*'
  return `SELECT ${cols} FROM "${name}" LIMIT ${limit} OFFSET ${offset}`
}

// 有未保存修改、正在编辑单元格、正在执行/保存时一律跳过，绝不打掉用户的输入。
// SQL 框被手动改过也不刷：重查会重写 sqlText，等于把用户正在写的语句删掉。
async function autoTick() {
  if (!autoRefresh.value || autoRefreshing) return
  if (!pagedMode.value || !currentTable.value) return
  if (running.value || saving.value || pending.size || editingCell.value) return
  const expected = browseSql(currentTable.value, pageSize.value, (page.value - 1) * pageSize.value)
  if (sqlText.value !== expected) return
  autoRefreshing = true
  try {
    await reloadPage(true)
  } catch (e) {
    // 自动刷新失败不打扰用户，保留上一次结果，等下一拍再试
  } finally {
    autoRefreshing = false
  }
}

function isEditable(col, row) {
  if (!editable.value) return false
  if (col === '_nbid') return false
  return row._nbid != null
}

function cellKey(row, col) {
  return `${row._nbid}|${col}`
}

function cellDisplay(row, col) {
  const key = cellKey(row, col)
  if (pending.has(key)) return pending.get(key)
  const v = row[col]
  return v == null ? '' : String(v)
}

function cellIsNull(row, col) {
  return row[col] == null && !pending.has(cellKey(row, col))
}

function startEdit(row, col) {
  if (!isEditable(col, row)) return
  editingCell.value = cellKey(row, col)
  nextTick(() => {
    editInputRef.value?.focus?.()
    editInputRef.value?.select?.()
  })
}

// 取消编辑（Esc）：不提交，直接还原为原值显示
function cancelEdit() {
  editingCell.value = ''
}

// 单元格变更：与原始值一致则视为撤销，否则记入待保存
function onCellChange(row, col, v) {
  const key = cellKey(row, col)
  const original = row[col] == null ? '' : String(row[col])
  if (v === original) {
    pending.delete(key)
  } else {
    pending.set(key, v)
  }
  editingCell.value = ''
}

function cancelPending() {
  pending.clear()
  editingCell.value = ''
}

// 存在未保存修改时弹确认；确认则清空待保存并返回 true，取消返回 false
async function guardDiscard(msg) {
  if (!pending.size) return true
  try {
    await ElMessageBox.confirm(msg, '提示', { confirmButtonText: '继续', cancelButtonText: '取消', type: 'warning' })
    pending.clear()
    editingCell.value = ''
    return true
  } catch {
    return false
  }
}

async function savePending() {
  if (!pending.size) return
  saving.value = true
  try {
    for (const [key, value] of pending) {
      const sep = key.indexOf('|')
      const rowid = Number(key.slice(0, sep))
      const column = key.slice(sep + 1)
      const res = await apiPost({
        type: 'file_db_update_cell',
        data: { path: props.path, table: editableTable.value, rowid, column, value },
      })
      if (res?.error) throw new Error(res.error)
    }
    ElMessage.success('修改已保存')
    pending.clear()
    await execQuery()
  } catch (e) {
    console.error('保存单元格失败:', e)
    ElMessage.error('保存失败: ' + (e.message || '未知错误'))
  } finally {
    saving.value = false
  }
}

// ================= 数据加载 =================
async function loadTables() {
  tablesLoading.value = true
  try {
    const data = await apiPost({ type: 'file_db_tables', data: { path: props.path } })
    // 服务端把权限 / 锁 / 路径问题放在 error 字段里返回；以前这里只取 tables，
    // 结果左侧永远空白、也没有任何提示，看起来就像「数据库打不开」。
    if (data?.error) {
      tables.value = []
      ElMessage.error('加载数据表失败: ' + dbErrorText(data.error))
      return
    }
    tables.value = data?.tables || []
  } catch (e) {
    console.error('加载数据表失败:', e)
    ElMessage.error('加载数据表失败: ' + (e.message || '未知错误'))
  } finally {
    tablesLoading.value = false
  }
}

// 点击左侧表：进入分页浏览模式
async function browseTable(t) {
  if (!(await guardDiscard('切换表将丢弃未保存的修改，是否继续？'))) return
  currentTable.value = t.name
  currentType.value = t.type || 'table'
  currentSchema.value = t.sql || ''
  editableTable.value = t.editable ? t.name : ''
  pagedMode.value = true
  page.value = 1
  prevPage = 1
  await reloadPage()
}

// 按当前分页参数生成浏览 SQL 并加载数据与总数；silent 用于自动刷新（不闪 loading）
async function reloadPage(silent = false) {
  const off = (page.value - 1) * pageSize.value
  sqlText.value = browseSql(currentTable.value, pageSize.value, off)
  await execQuery(silent)
  await loadTotalCount(silent)
}

// 执行 SQL（手动执行，退出分页模式；单表 SELECT 结果仍可内联编辑）
async function runSql() {
  if (!sqlText.value.trim()) {
    ElMessage.warning('请输入 SQL')
    return
  }
  if (!(await guardDiscard('执行 SQL 将丢弃未保存的修改，是否继续？'))) return
  pagedMode.value = false
  totalRows.value = null
  currentTable.value = ''
  currentType.value = 'table'
  currentSchema.value = ''
  await execQuery()
}

async function execQuery(silent = false) {
  if (!silent) running.value = true
  resultError.value = ''
  execInfo.value = ''
  try {
    const data = await apiPost({ type: 'file_db_query', data: { path: props.path, sql: sqlText.value } })
    if (data?.error) {
      resultError.value = dbErrorText(data.error)
      columns.value = []
      rows.value = []
      editableTable.value = ''
      return
    }
    if (data?.columns) {
      columns.value = data.columns || []
      rows.value = data.rows || []
      execInfo.value = ''
      // 空表没有结果行，列名取建表元信息，表头才不会整块消失。
      if (pagedMode.value && currentTable.value && !rows.value.length) {
        const meta = tables.value.find((t) => t.name === currentTable.value)
        columns.value = meta?.columns || []
      }
      // 分页浏览时按表的元信息决定能否改格；手动 SQL 结果只读。
      editableTable.value = pagedMode.value && currentTable.value && tableEditable(currentTable.value) ? currentTable.value : ''
    } else {
      columns.value = []
      rows.value = []
      editableTable.value = ''
      const parts = []
      if (data?.rows_affected != null) parts.push(`影响 ${data.rows_affected} 行`)
      if (data?.last_insert_id != null && data.last_insert_id !== 0) parts.push(`自增ID ${data.last_insert_id}`)
      execInfo.value = parts.join('，') || '执行成功'
    }
  } catch (e) {
    console.error('执行 SQL 失败:', e)
    if (!silent) resultError.value = e.message || '执行 SQL 失败'
  } finally {
    if (!silent) running.value = false
  }
}

// 常见失败给成能直接行动的中文；其余原样展示 SQLite 的报错
function dbErrorText(raw) {
  const text = String(raw || '')
  if (text === 'file_locked') return '该文件已被锁定：请先在文件管理里解锁，再查看数据库'
  if (text === '路径不合法' || text === '路径不能为空') return text
  return text
}

// 分页浏览模式下查询总行数
async function loadTotalCount(silent = false) {
  if (!pagedMode.value || !currentTable.value) return
  try {
    const data = await apiPost({
      type: 'file_db_query',
      data: { path: props.path, sql: `SELECT COUNT(*) AS "_nbc" FROM "${currentTable.value}"` },
    })
    if (data?.rows?.length && data.rows[0][0] != null) {
      totalRows.value = Number(data.rows[0][0])
    }
  } catch (e) {
    if (!silent) totalRows.value = null
  }
}

// 翻页：丢弃未保存修改后重载；取消则还原页码
async function onCurrentChange(p) {
  if (!(await guardDiscard('翻页将丢弃未保存的修改，是否继续？'))) {
    page.value = prevPage
    return
  }
  prevPage = p
  await reloadPage()
}

// 修改每页条数：回到第一页并重载；取消则还原
async function onSizeChange(s) {
  const oldSize = prevPageSize
  const oldPage = prevPage
  if (!(await guardDiscard('修改每页条数将丢弃未保存的修改，是否继续？'))) {
    pageSize.value = oldSize
    page.value = oldPage
    return
  }
  prevPageSize = s
  pageSize.value = s
  page.value = 1
  prevPage = 1
  await reloadPage()
}

function clearSql() {
  sqlText.value = ''
  columns.value = []
  rows.value = []
  resultError.value = ''
  execInfo.value = ''
  pagedMode.value = false
  totalRows.value = null
  editableTable.value = ''
  currentTable.value = ''
  currentType.value = 'table'
  currentSchema.value = ''
  pending.clear()
  editingCell.value = ''
}

// 刷新：重列表 + 重载当前数据
async function refreshAll() {
  await loadTables()
  if (currentTable.value) {
    await reloadPage()
  } else if (sqlText.value) {
    await execQuery()
  }
}

// 展示列：rowid 只用于定位行，不作为数据列显示。
const displayColumns = computed(() => columns.value.filter((c) => c !== '_nbid'))

const gridData = computed(() =>
  rows.value.map((r) => {
    const obj = {}
    columns.value.forEach((c, ci) => (obj[c] = r[ci]))
    return obj
  }),
)

onMounted(() => {
  loadTables()
  autoTimer = setInterval(autoTick, AUTO_REFRESH_MS)
})

onBeforeUnmount(() => {
  if (autoTimer) {
    clearInterval(autoTimer)
    autoTimer = null
  }
})
</script>

<template>
  <Teleport to="body" :disabled="embedded">
    <div class="db-mask" :class="{ 'is-embedded': embedded }">
      <div class="db-header">
        <ElButton v-if="!embedded" text :icon="ArrowLeft" @click="emit('close')">返回</ElButton>
        <span class="db-title" :title="path">{{ path }}</span>
        <div class="db-header-actions">
          <ElButton
            text
            size="small"
            :type="autoRefresh ? 'primary' : ''"
            :title="autoRefresh ? '每 3 秒自动重查当前表；有未保存修改时暂停' : '当前需手动刷新'"
            @click="toggleAutoRefresh"
          >
            {{ autoRefresh ? '实时刷新：开' : '实时刷新：关' }}
          </ElButton>
          <ElButton text :icon="Refresh" title="刷新" @click="refreshAll" />
        </div>
      </div>

      <div class="db-body">
        <aside class="db-sidebar">
          <div class="db-sidebar-title">数据表</div>
          <div v-if="tablesLoading" v-loading="true" class="db-sidebar-loading"></div>
          <template v-else>
            <div
              v-for="t in tables"
              :key="t.name"
              class="db-table-item"
              :class="{ 'is-active': t.name === currentTable }"
              @click="browseTable(t)"
            >
              <ElIcon :size="14" :color="t.type === 'view' ? '#e6a23c' : '#409eff'">
                <Document v-if="t.type === 'view'" />
                <Grid v-else />
              </ElIcon>
              <span class="db-table-name" :title="t.name">{{ t.name }}</span>
            </div>
            <ElEmpty v-if="!tables.length" description="无数据表" :image-size="60" />
          </template>
        </aside>

        <main class="db-main">
          <div class="db-sql">
            <div class="db-sql-bar">
              <ElButton size="small" type="primary" :loading="running" @click="runSql">
                <ElIcon class="db-run-icon"><CaretRight /></ElIcon>
                执行
              </ElButton>
              <ElButton size="small" @click="clearSql">清空</ElButton>
              <span class="db-sql-tip">点击左侧表名自动生成查询；支持任意 SQL（查询 / 插入 / 更新 / 删除）</span>
            </div>
            <div class="db-sql-editor">
              <MonacoEditor v-model="sqlText" language="sql" />
            </div>
          </div>

          <div class="db-result">
            <div class="db-result-bar">
              <div class="db-result-left">
                <template v-if="resultTitle">
                  <span class="db-result-title">{{ resultTitle }}</span>
                  <ElTag v-if="currentType === 'view' && currentTable" size="small" type="warning">视图</ElTag>
                  <span v-if="totalRows != null" class="db-result-count">共 {{ totalRows }} 行</span>
                </template>
                <span v-if="rows.length" class="db-result-count">当前显示 {{ rows.length }} 行</span>
              </div>
              <div v-if="editable" class="db-result-actions">
                <span v-if="pendingSize" class="db-pending-count">待保存 {{ pendingSize }} 项</span>
                <ElButton size="small" :disabled="!pendingSize" @click="cancelPending">取消修改</ElButton>
                <ElButton size="small" type="primary" :disabled="!pendingSize" :loading="saving" @click="savePending">
                  保存修改
                </ElButton>
              </div>
            </div>

            <ElAlert
              v-if="resultError"
              type="error"
              :closable="false"
              show-icon
              :title="resultError"
              class="db-alert"
            />
            <ElAlert
              v-else-if="execInfo"
              type="success"
              :closable="false"
              show-icon
              :title="execInfo"
              class="db-alert"
            />
            <div v-if="pagedMode && currentTable && !editable" class="db-tip">
              该表为视图或 WITHOUT ROWID 表，不支持单元格编辑，请使用 SQL 修改
            </div>

            <div v-loading="running" class="db-grid">
              <template v-if="columns.length">
                <ElTable :data="gridData" size="small" border class="db-table">
                  <ElTableColumn
                    v-for="col in displayColumns"
                    :key="col"
                    :prop="col"
                    :label="col"
                    :min-width="isMobile ? 110 : 150"
                    show-overflow-tooltip
                  >
                    <template #default="{ row }">
                      <el-input
                        v-if="editingCell === cellKey(row, col)"
                        ref="editInputRef"
                        :model-value="cellDisplay(row, col)"
                        size="small"
                        placeholder="NULL"
                        @blur="onCellChange(row, col, $event.target.value)"
                        @keydown.enter.prevent="onCellChange(row, col, $event.target.value)"
                        @keydown.esc.prevent="cancelEdit"
                      />
                      <span
                        v-else-if="isEditable(col, row)"
                        class="db-cell-text is-editable"
                        :class="{ 'is-null': cellIsNull(row, col) }"
                        :title="cellDisplay(row, col) || (cellIsNull(row, col) ? 'NULL' : '')"
                        @click="startEdit(row, col)"
                      >
                        {{ cellDisplay(row, col) || (cellIsNull(row, col) ? 'NULL' : '') }}
                      </span>
                      <span v-else class="db-cell-text" :class="{ 'is-null': cellIsNull(row, col) }">
                        {{ cellDisplay(row, col) || (cellIsNull(row, col) ? 'NULL' : '') }}
                      </span>
                    </template>
                  </ElTableColumn>
                </ElTable>
              </template>
              <ElEmpty
                v-else-if="!running && !resultError && !execInfo"
                description="点击左侧表名浏览数据，或输入 SQL 后执行"
                class="db-empty"
              />
            </div>

            <ElPagination
              v-if="pagedMode && totalRows != null"
              v-model:current-page="page"
              v-model:page-size="pageSize"
              class="db-pagination"
              background
              :small="isMobile"
              :layout="isMobile ? 'prev, pager, next' : 'total, sizes, prev, pager, next, jumper'"
              :total="totalRows"
              :page-sizes="[20, 50, 100, 200]"
              @current-change="onCurrentChange"
              @size-change="onSizeChange"
            />

            <ElCollapse v-if="currentSchema" class="db-schema">
              <ElCollapseItem title="建表语句" :name="1">
                <pre class="db-schema-sql">{{ currentSchema }}</pre>
              </ElCollapseItem>
            </ElCollapse>
          </div>
        </main>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.db-mask {
  position: fixed;
  inset: 0;
  z-index: 3000;
  background: var(--el-bg-color);
  display: flex;
  flex-direction: column;
}

/* 标签页内布局：高度由编辑区决定，不再盖住标签栏和侧栏 */
.db-mask.is-embedded {
  position: relative;
  inset: auto;
  z-index: auto;
  width: 100%;
  height: 100%;
  min-height: 0;
  flex: 1;
}

.db-header {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 16px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  flex-shrink: 0;
}

.db-title {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.db-body {
  flex: 1;
  min-height: 0;
  display: flex;
}

.db-sidebar {
  width: 200px;
  flex-shrink: 0;
  border-right: 1px solid var(--el-border-color-lighter);
  overflow-y: auto;
  padding: 8px;
  display: flex;
  flex-direction: column;
}

.db-sidebar-title {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  padding: 4px 8px 8px;
  flex-shrink: 0;
}

.db-sidebar-loading {
  flex: 1;
  min-height: 120px;
}

.db-table-item {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 8px;
  border-radius: 6px;
  cursor: pointer;
  font-size: 13px;
  color: var(--el-text-color-regular);
}

.db-table-item:hover {
  background: var(--el-fill-color-light);
}

.db-table-item.is-active {
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.db-table-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.db-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  min-height: 0;
}

.db-sql {
  flex-shrink: 0;
  padding: 10px 12px 6px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.db-sql-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 8px;
  flex-wrap: wrap;
}

.db-run-icon {
  margin-right: 2px;
}

.db-sql-tip {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.db-sql-editor {
  height: 150px;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  overflow: hidden;
}

.db-result {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: 8px 12px 12px;
}

.db-result-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
  margin-bottom: 8px;
}

.db-result-left {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.db-result-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  max-width: 220px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.db-result-count {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.db-result-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.db-pending-count {
  font-size: 12px;
  color: var(--el-color-warning);
}

.db-alert {
  margin-bottom: 8px;
  flex-shrink: 0;
}

.db-tip {
  margin-bottom: 8px;
  padding: 6px 10px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  background: var(--el-fill-color-light);
  border-radius: 4px;
  flex-shrink: 0;
}

.db-grid {
  flex: 1;
  min-height: 120px;
  overflow: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 4px;
}

.db-empty {
  height: 100%;
}

.db-cell-text {
  display: block;
  font-size: 13px;
  color: var(--el-text-color-primary);
  max-width: 320px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.db-cell-text.is-editable {
  cursor: pointer;
  min-height: 24px;
  line-height: 24px;
  border-radius: 3px;
}

.db-cell-text.is-editable:hover {
  background: var(--el-color-primary-light-9);
  outline: 1px solid var(--el-color-primary-light-5);
}

.db-cell-text.is-null {
  color: var(--el-text-color-placeholder);
  font-style: italic;
}

.db-schema {
  flex-shrink: 0;
  margin-top: 8px;
}

.db-pagination {
  flex-shrink: 0;
  margin-top: 8px;
  justify-content: flex-end;
}

.db-schema-sql {
  margin: 0;
  padding: 10px 12px;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
  background: var(--el-fill-color-light);
  border-radius: 4px;
  overflow-x: auto;
  white-space: pre-wrap;
  word-break: break-all;
}

@media (max-width: 768px) {
  .db-header {
    padding: 8px 10px;
  }

  .db-body {
    flex-direction: column;
  }

  .db-sidebar {
    width: 100%;
    height: 46px;
    flex-direction: row;
    align-items: center;
    gap: 4px;
    overflow-x: auto;
    overflow-y: hidden;
    border-right: none;
    border-bottom: 1px solid var(--el-border-color-lighter);
    padding: 4px 8px;
  }

  .db-sidebar-title {
    padding: 0 6px 0 0;
    flex-shrink: 0;
  }

  .db-table-item {
    flex-shrink: 0;
    padding: 5px 8px;
    white-space: nowrap;
  }

  .db-sql {
    padding: 8px 8px 6px;
  }

  .db-sql-editor {
    height: 110px;
  }

  .db-sql-tip {
    display: none;
  }

  .db-result {
    padding: 8px 8px 10px;
  }

  .db-result-bar {
    gap: 4px;
  }

  .db-result-title {
    max-width: 140px;
  }

  .db-result-actions {
    width: 100%;
    justify-content: flex-end;
  }

  .db-cell-text {
    max-width: 180px;
  }
}
</style>
