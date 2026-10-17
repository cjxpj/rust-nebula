<template>
  <div class="custom-page">
    <iframe v-if="url" :src="url" class="frame" referrerpolicy="no-referrer" />
    <div v-else class="empty">该菜单未配置页面地址（url）</div>
  </div>
</template>

<script setup>
defineProps({
  url: { type: String, default: '' },
})
</script>

<style scoped>
.custom-page {
  width: 100%;
  height: 100%;
  min-height: calc(100vh - 80px);
  display: flex;
  flex-direction: column;
}
.frame {
  flex: 1;
  width: 100%;
  border: 0;
  background: #fff;
}
.empty {
  padding: 32px;
  opacity: 0.7;
}
</style>
