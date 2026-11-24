<template>
  <div class="page-loading">
    <span class="page-loading-spinner"></span>
    <span>加载页面中...</span>
  </div>
</template>

<style scoped>
/* 页面 chunk 未就绪时的加载页：标签先打开，内容到达后再替换，避免出现空白编辑区 */
.page-loading {
  height: 100%;
  min-height: 200px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 12px;
  font-size: 14px;
  color: var(--el-text-color-secondary, #909399);
}

.page-loading-spinner {
  width: 26px;
  height: 26px;
  border: 2px solid var(--el-border-color, #dcdfe6);
  border-top-color: var(--el-color-primary, #409eff);
  border-radius: 50%;
  animation: page-loading-spin 0.8s linear infinite;
}

@keyframes page-loading-spin {
  to {
    transform: rotate(360deg);
  }
}
</style>
