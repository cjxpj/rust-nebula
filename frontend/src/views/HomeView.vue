<template>
  <div class="background" :style="{ '--bg-image': bgImage, '--bg-opacity': bgOpacity, backgroundColor: bgColor || 'var(--el-bg-color)' }"></div>
  <ElConfigProvider>
    <div class="layout" :class="{ 'vsc-dark': isDarkMode, 'is-mobile': isMobile, 'has-bg': !!bgImage }">
      <header v-if="isMobile && activePage !== 'file-manager'" class="vsc-topbar">
        <button class="vsc-icon-btn" title="打开菜单" @click="mobileMenuOpen = true">
          <ElIcon><Menu /></ElIcon>
        </button>
        <span class="vsc-topbar-title">{{ pageTitle }}</span>
      </header>

      <div class="vsc-body">
        <nav v-if="!isMobile" class="vsc-activity">
          <div ref="activityListRef" class="vsc-activity-list">
            <div
              class="vsc-activity-indicator"
              :class="{ 'is-ready': activityIndicator.ready, 'is-visible': activityIndicator.visible }"
              :style="{ transform: `translateY(${activityIndicator.top}px)`, height: activityIndicator.height + 'px' }"
            ></div>
            <button
              v-for="entry in activityEntries"
              :key="entry.key"
              class="vsc-activity-btn"
              :class="{ active: isEntryActive(entry) }"
              :data-activity-key="entry.key"
              :title="entryTitle(entry)"
              @click="onActivityClick(entry)"
            >
              <ElIcon><component :is="iconOf(entryIcon(entry)) || Grid" /></ElIcon>
            </button>
          </div>
          <div class="vsc-activity-footer">
            <button
              class="vsc-activity-btn"
              :title="isDarkMode ? '切换为浅色模式' : '切换为深色模式'"
              @click="toggleTheme"
            >
              <ElIcon v-if="isDarkMode"><Moon /></ElIcon>
              <ElIcon v-else><Sunny /></ElIcon>
            </button>
            <button class="vsc-activity-btn" title="退出登录" @click="logout">
              <ElIcon><SwitchButton /></ElIcon>
            </button>
          </div>
        </nav>

        <Transition name="vsc-sidebar-collapse">
          <aside
            v-if="!isMobile && !sidebarCollapsed"
            class="vsc-sidebar"
            :style="{ width: sidebarWidth + 'px', '--vsc-sidebar-width': sidebarWidth + 'px' }"
          >
            <Transition name="vsc-side" mode="out-in">
          <div
            v-if="activeSection.type === 'files'"
            class="vsc-files"
            :class="{ 'is-drop-active': filesDragActive }"
            @dragenter="onFilesDragEnter"
            @dragover="onFilesRootDragOver"
            @dragleave="onFilesDragLeave"
            @drop="onFilesRootDrop"
          >
            <div class="vsc-files-bar">
              <ElSwitch
                v-if="aiCollaborationAvailable"
                class="vsc-mode-switch"
                :model-value="workspaceMode"
                inline-prompt
                size="small"
                :width="68"
                active-value="solo"
                inactive-value="ide"
                active-text="SOLO"
                inactive-text="IDE"
                @change="onWorkspaceModeChange"
              />
              <button class="vsc-icon-btn" title="刷新" @click="loadFileExplorer()">
                <ElIcon><Refresh /></ElIcon>
              </button>
            </div>
            <div v-if="uploadState" class="vsc-files-upload">
              <span class="vsc-files-upload-name">{{ uploadState.name }}</span>
              <ElProgress :percentage="uploadState.percent" :stroke-width="4" :show-text="false" />
            </div>
            <div v-loading="fileExplorer.loading" class="vsc-files-list" @contextmenu.prevent="onFilesContextMenu">
              <TransitionGroup name="vsc-file-tree" tag="div" class="vsc-file-tree">
                <div
                  v-for="entry in visibleFileEntries"
                  :key="entry.node.path"
                  class="vsc-file-item"
                  :class="{ 'is-drop-target': filesDropPath === entry.node.path }"
                  :style="{ paddingLeft: 14 + entry.depth * 14 + 'px' }"
                  :title="entry.node.path"
                  role="button"
                  tabindex="0"
                  draggable="true"
                  @click="onExplorerEntry(entry.node)"
                  @keydown.enter="onExplorerEntry(entry.node)"
                  @dragstart="onExplorerEntryDragStart($event, entry.node)"
                  @dragend="onExplorerEntryDragEnd"
                  @contextmenu.prevent.stop="onEntryContextMenu($event, entry.node)"
                  @dragover="onEntryDragOver($event, entry.node)"
                  @drop="onEntryDrop($event, entry.node)"
                >
                  <ElIcon
                    class="vsc-file-caret"
                    :class="{ expanded: entry.node.dir && entry.node.expanded }"
                    :size="12"
                  >
                    <ArrowRight v-if="entry.node.dir" />
                  </ElIcon>
                  <ElIcon :size="15" :color="entry.node.dir ? '#e6a23c' : '#409eff'">
                    <FolderOpened v-if="entry.node.dir && entry.node.expanded" />
                    <Folder v-else-if="entry.node.dir" />
                    <Document v-else />
                  </ElIcon>
                  <span class="vsc-file-name">{{ entry.node.name }}</span>
                  <ElIcon v-if="entry.node.loading" class="vsc-file-loading" :size="12"><Loading /></ElIcon>
                </div>
              </TransitionGroup>
              <div v-if="!visibleFileEntries.length && !fileExplorer.loading" class="vsc-sidebar-empty">
                目录为空
              </div>
            </div>
            <div v-if="filesDragActive" class="vsc-drop-mask">
              <ElIcon :size="26"><UploadFilled /></ElIcon>
              <span>{{ filesDropLabel }}</span>
            </div>
          </div>
          <div v-else-if="activeSection.type === 'run'" class="vsc-run">
            <div class="vsc-run-head">运行和调试</div>
            <div class="vsc-run-file" :title="dbgFilePath">{{ dbgFilePath || '未打开文件' }}</div>
            <button
              class="vsc-run-btn"
              :disabled="!canRunActiveFile || ideDebug.session !== 'idle'"
              @click="runActiveFile"
            >
              <ElIcon><VideoPlay /></ElIcon>
              <span>{{ ideDebug.session === 'idle' ? '运行当前文件' : '调试运行中' }}</span>
            </button>
            <button
              class="vsc-run-btn vsc-run-btn--ghost"
              :title="`打开 ${DEBUG_DIC_PATH}（首次点击自动创建可运行的样例）`"
              @click="openDebugDic"
            >
              <ElIcon><Document /></ElIcon>
              <span>打开调试词库</span>
            </button>
            <button
              class="vsc-run-btn vsc-run-btn--ghost"
              title="临时词库（.n）：不写入本地文件，源码存在浏览器里，刷新不丢失"
              @click="openTempDic"
            >
              <ElIcon><Document /></ElIcon>
              <span>打开临时词库</span>
            </button>
            <button
              class="vsc-run-btn vsc-run-btn--ghost"
              title="临时网页词库（.wn）：不写入本地文件，源码存在浏览器里，刷新不丢失"
              @click="openTempWebDic"
            >
              <ElIcon><Monitor /></ElIcon>
              <span>打开临时网页词库</span>
            </button>
            <div v-if="ideDebug.session !== 'idle'" class="vsc-dbg-toolbar">
              <button :disabled="ideDebug.session !== 'paused'" @click="resume('continue')">继续</button>
              <button :disabled="ideDebug.session !== 'paused'" @click="resume('next')">跳过</button>
              <button :disabled="ideDebug.session !== 'paused'" @click="resume('stepIn')">进入</button>
              <button :disabled="ideDebug.session !== 'paused'" @click="resume('stepOut')">跳出</button>
              <button @click="stopSession()">停止</button>
            </div>
            <div v-else class="vsc-run-hint">
              {{ runHint }}
            </div>

            <div class="vsc-dbg-sections">
              <section class="vsc-dbg-sec">
                <button class="vsc-dbg-head" @click="toggleDbgSection('bps')">
                  <ElIcon class="vsc-dbg-caret" :class="{ open: dbgSections.bps }"><ArrowRight /></ElIcon>
                  <span>断点</span>
                  <span class="vsc-dbg-count">{{ dbgBreakpoints.length }}</span>
                </button>
                <div v-show="dbgSections.bps" class="vsc-dbg-body">
                  <div v-if="!dbgBreakpoints.length" class="vsc-dbg-empty">点行号左侧即可下断点</div>
                  <div v-for="line in dbgBreakpoints" :key="line" class="vsc-dbg-row">
                    <span class="vsc-dbg-dot" />
                    <span class="vsc-dbg-name">{{ (dbgFilePath || '').split('/').pop() }}</span>
                    <span class="vsc-dbg-line">:{{ line }}</span>
                  </div>
                </div>
              </section>

              <section class="vsc-dbg-sec">
                <button class="vsc-dbg-head" @click="toggleDbgSection('vars')">
                  <ElIcon class="vsc-dbg-caret" :class="{ open: dbgSections.vars }"><ArrowRight /></ElIcon>
                  <span>变量</span>
                  <span class="vsc-dbg-count">{{ dbgFuncName }}</span>
                </button>
                <div v-show="dbgSections.vars" class="vsc-dbg-body">
                  <div v-if="!dbgVarRows.length" class="vsc-dbg-empty">
                    {{ ideDebug.session === 'paused' ? '暂停现场无变量' : '运行 / 断点命中后显示变量' }}
                  </div>
                  <template v-for="row in dbgVarRows" :key="row.id">
                    <div v-if="row.scope" class="vsc-dbg-row clickable" @click="toggleDbgNode(row.id)">
                      <span class="vsc-dbg-caret-inline">{{ row.collapsed ? '▸' : '▾' }}</span>
                      <span class="vsc-dbg-name">{{ row.name }}</span>
                      <span class="vsc-dbg-line">{{ row.count }}</span>
                    </div>
                    <div
                      v-else
                      class="vsc-dbg-row"
                      :style="{ paddingLeft: 8 + row.depth * 12 + 'px' }"
                    >
                      <span
                        v-if="row.hasChildren"
                        class="vsc-dbg-caret-inline"
                        @click="toggleDbgNode(row.id)"
                      >{{ dbgCollapsed[row.id] ? '▸' : '▾' }}</span>
                      <span class="vsc-dbg-name" :title="row.name">{{ row.name }}</span>
                      <span class="vsc-dbg-val" :title="row.value">{{ row.value }}</span>
                    </div>
                  </template>
                </div>
              </section>

              <section class="vsc-dbg-sec">
                <button class="vsc-dbg-head" @click="toggleDbgSection('stack')">
                  <ElIcon class="vsc-dbg-caret" :class="{ open: dbgSections.stack }"><ArrowRight /></ElIcon>
                  <span>调用堆栈</span>
                  <span class="vsc-dbg-count">{{ (ideDebug.frames || []).length }}</span>
                </button>
                <div v-show="dbgSections.stack" class="vsc-dbg-body">
                  <div v-if="!ideDebug.frames.length" class="vsc-dbg-empty">
                    {{ ideDebug.session === 'paused' ? '当前没有栈帧' : '暂停后显示调用栈' }}
                  </div>
                  <div
                    v-for="frame in ideDebug.frames"
                    :key="frame.id"
                    class="vsc-dbg-row clickable"
                    :class="{ active: frame.id === ideDebug.frameId }"
                    @click="selectFrame(frame)"
                  >
                    <span class="vsc-dbg-name" :title="frame.name">{{ frame.name }}</span>
                    <span class="vsc-dbg-line">:{{ frame.line }}</span>
                  </div>
                </div>
              </section>

              <section class="vsc-dbg-sec">
                <button class="vsc-dbg-head" @click="toggleDbgSection('watch')">
                  <ElIcon class="vsc-dbg-caret" :class="{ open: dbgSections.watch }"><ArrowRight /></ElIcon>
                  <span>监视</span>
                  <span class="vsc-dbg-count">{{ ideDebug.watch.length }}</span>
                </button>
                <div v-show="dbgSections.watch" class="vsc-dbg-body">
                  <div class="vsc-dbg-watch-add">
                    <input
                      v-model="dbgWatchInput"
                      class="vsc-dbg-watch-input"
                      placeholder="添加监视表达式"
                      spellcheck="false"
                      @keydown.enter.prevent="dbgAddWatch"
                    />
                    <button class="vsc-dbg-watch-btn" title="添加监视" @click="dbgAddWatch">＋</button>
                  </div>
                  <div v-if="!ideDebug.watch.length" class="vsc-dbg-empty">还没有监视表达式</div>
                  <div v-for="expr in ideDebug.watch" :key="expr" class="vsc-dbg-row">
                    <span class="vsc-dbg-name" :title="expr">{{ expr }}</span>
                    <span
                      class="vsc-dbg-val"
                      :class="{ 'is-error': ideDebug.watchValues[expr] && ideDebug.watchValues[expr].error }"
                    >{{ dbgWatchText(expr) }}</span>
                    <span class="vsc-dbg-del" title="删除监视" @click="removeWatch(expr)">✕</span>
                  </div>
                </div>
              </section>
            </div>
          </div>
          <div v-else class="vsc-sidebar-list">
            <button
              v-for="item in sidebarItems"
              :key="`i:${item.id}`"
              class="vsc-sidebar-item"
              :class="{ active: activePage === item.id }"
              :title="item.title"
              @click="onSidebarItemClick(item)"
              @contextmenu="onSidebarItemContextMenu($event, item)"
            >
              <ElIcon v-if="iconOf(item.icon)"><component :is="iconOf(item.icon)" /></ElIcon>
              <span class="vsc-sidebar-item-text">{{ item.title }}</span>
            </button>
            <div v-if="!sidebarItems.length" class="vsc-sidebar-empty">没有可显示的页面</div>
          </div>
            </Transition>
          </aside>
        </Transition>

        <Transition name="vsc-sidebar-collapse">
          <div
            v-if="!isMobile && !sidebarCollapsed"
            class="vsc-sidebar-resizer"
            title="拖动调整侧栏宽度"
            @mousedown="startSidebarResize"
          ></div>
        </Transition>

        <input
          ref="ctxFileInput"
          type="file"
          multiple
          class="vsc-file-input-hidden"
          @change="onCtxFileInputChange"
        />

        <Teleport to="body">
          <div
            v-if="ctxMenu"
            class="vsc-ctx-menu"
            :style="{ left: ctxMenu.x + 'px', top: ctxMenu.y + 'px' }"
            @click.stop
            @contextmenu.prevent.stop
          >
            <template v-if="ctxMenu.node && ctxMenu.node.dir">
              <div class="vsc-ctx-item" @click="runCtxCommand('new-file')">新建文件</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-dir')">新建文件夹</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('upload')">上传文件</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('copy-path')">复制路径</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('copy-rel-path')">复制相对路径</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('rename')">重命名</div>
              <div class="vsc-ctx-item vsc-ctx-danger" @click="runCtxCommand('delete')">删除</div>
            </template>
            <template v-else-if="ctxMenu.node">
              <div class="vsc-ctx-item" @click="runCtxCommand('open')">打开</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('copy-path')">复制路径</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('copy-rel-path')">复制相对路径</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('rename')">重命名</div>
              <div class="vsc-ctx-item vsc-ctx-danger" @click="runCtxCommand('delete')">删除</div>
            </template>
            <template v-else>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-file')">新建文件</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-dir')">新建文件夹</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('upload')">上传文件</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('refresh')">刷新</div>
            </template>
          </div>
        </Teleport>

        <Teleport to="body">
          <div
            v-if="navCtx"
            class="vsc-ctx-menu"
            :style="{ left: navCtx.x + 'px', top: navCtx.y + 'px' }"
            @click.stop
            @contextmenu.prevent.stop
          >
            <div class="vsc-ctx-item" @click="runNavCtxCommand('docs')">查看文档</div>
          </div>
        </Teleport>

        <Teleport to="body">
          <div
            v-if="tabCtx"
            class="vsc-ctx-menu"
            :style="{ left: tabCtx.x + 'px', top: tabCtx.y + 'px' }"
            @click.stop
            @contextmenu.prevent.stop
          >
            <template v-if="tabCtx.source === 'main' && tabCtx.id">
              <div class="vsc-ctx-item" @click="runTabCtxCommand('close')">关闭</div>
              <div class="vsc-ctx-item" @click="runTabCtxCommand('others')">关闭其他</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runTabCtxCommand('move-right')">移到右侧编辑器</div>
              <div class="vsc-ctx-sep"></div>
            </template>
            <template v-else-if="tabCtx.source === 'pane'">
              <div class="vsc-ctx-item" @click="runTabCtxCommand('close')">关闭</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runTabCtxCommand('move-main')">移到主编辑器</div>
              <div class="vsc-ctx-item" @click="runTabCtxCommand('move-right')">移到新编辑器组</div>
              <div class="vsc-ctx-sep"></div>
            </template>
            <div class="vsc-ctx-item" @click="runTabCtxCommand('all')">全部关闭</div>
          </div>
        </Teleport>

        <main class="vsc-editor">
          <aside
            v-if="!isMobile && aiCollaborationAvailable && workspaceMode === 'solo'"
            class="vsc-ai-dock"
            :style="{ width: aiDockWidth + 'px' }"
          >
            <component :is="AiChatView" v-if="AiChatView" panel-only />
          </aside>
          <div
            v-if="!isMobile && aiCollaborationAvailable && workspaceMode === 'solo'"
            class="vsc-ai-resizer"
            @mousedown="startAiDockResize"
          ></div>
          <div class="vsc-editor-groups" :class="{ 'is-split': splitPanes.length > 0 }">
            <section
              class="vsc-editor-group"
              :class="{ 'is-drop-target': dropGroupKey === '0' }"
              :style="{ flexGrow: mainSize }"
              @dragover="onGroupDragOver($event, 0)"
              @dragleave="onGroupDragLeave($event, 0)"
              @drop="onGroupDrop($event, 0)"
            >
              <div
                v-if="!isMobile"
                class="vsc-tabs"
                @dragover="onOutputDragOver"
                @dragleave="onOutputDragLeave"
                @drop="onOutputDrop"
              >
                <div class="vsc-tabs-scroll" @contextmenu.prevent="onTabsBarContextMenu">
                  <div
                    v-for="tab in openTabs"
                    :key="tab.id"
                    class="vsc-tab"
                    :class="{ 'is-active': tab.id === activeTabId }"
                    :title="tabTitle(tab.id)"
                    draggable="true"
                    @click="activateTab(tab.id)"
                    @mousedown.middle.prevent="closeTab(tab.id)"
                    @contextmenu.prevent.stop="onTabContextMenu($event, tab)"
                    @dragstart="onTabDragStart($event, tab)"
                    @dragover="onTabDragOver($event)"
                    @drop="onTabDrop($event, tab)"
                    @dragend="onTabDragEnd"
                  >
                    <ElIcon v-if="tabIcon(tab.id)" class="vsc-tab-icon">
                      <component :is="tabIcon(tab.id)" />
                    </ElIcon>
                    <span class="vsc-tab-label">{{ tabTitle(tab.id) }}</span>
                    <span v-if="tab.dirty" class="vsc-tab-dot"></span>
                    <span class="vsc-tab-close" @click.stop="closeTab(tab.id)">
                      <ElIcon><Close /></ElIcon>
                    </span>
                  </div>
                </div>
                <div v-if="canSplitActiveTab" class="vsc-tabs-actions">
                  <button
                    class="vsc-icon-btn"
                    title="向右拆分编辑器"
                    @click="splitRight"
                  >
                    <svg class="vsc-split-icon-svg" viewBox="0 0 16 16" aria-hidden="true">
                      <rect x="1.6" y="2.6" width="12.8" height="10.8" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.2" />
                      <line x1="8" y1="2.6" x2="8" y2="13.4" stroke="currentColor" stroke-width="1.2" />
                    </svg>
                  </button>
                </div>
                <div v-if="outputDropActive" class="vsc-tabs-drop-hint">
                  松开在新标签页中查看运行输出
                </div>
              </div>
              <div
                id="main-content"
                class="vsc-editor-body"
                :class="{ 'vsc-editor-body--flush': activeTabIsEditor || activePage === 'file-manager' || activePage === 'doc-view' || isTempDicPage(activePage) || activePageIsCustom }"
              >
                <component :is="currentView" v-if="!activeTabIsEditor" v-bind="currentViewProps" />

                <component
                  :is="FileManagerView"
                  v-if="FileManagerView"
                  v-for="tab in fileTabs"
                  v-show="tab.id === activeTabId"
                  :key="tab.id"
                  :file-path="tab.path"
                  :active="tab.id === activeTabId"
                  :focus-line="tab.revealLine || 0"
                  :focus-token="tab.revealToken || 0"
                  @dirty-change="(dirty) => (tab.dirty = dirty)"
                />

                <!-- 数据库标签：和文件标签一样常驻，切换只 v-show 隐藏，
                     已选的表 / 写了一半的 SQL 都不会丢。
                     外面必须包一层 div：组件根是 Teleport，v-show 挂不到它上面 -->
                <div
                  v-for="tab in dbTabs"
                  v-show="tab.id === activeTabId"
                  :key="tab.id"
                  class="vsc-db-host"
                >
                  <component
                    :is="DbBrowserView"
                    v-if="DbBrowserView"
                    :path="tab.path"
                    embedded
                    @dirty-change="(dirty) => (tab.dirty = dirty)"
                  />
                </div>

                <!-- 运行输出标签：由底部调试面板拖到标签栏生成，
                     输出 / 问题 / 预览三种视图与底部面板完全一致 -->
                <div
                  v-for="tab in outputTabs"
                  v-show="tab.id === activeTabId"
                  :key="tab.id"
                  class="vsc-output-host"
                >
                  <RunOutputPanel
                    v-model:tab="tab.outputTab"
                    :path="tab.path"
                    :output="tab.output"
                    :segments="tab.segments || []"
                    :problems="tab.problems"
                    :session="tab.session"
                    :line="tab.line"
                    @run="f5Shortcut()"
                  />
                </div>

                <ElBacktop target="#main-content" :right="16" :bottom="16">
                  <ElIcon><ArrowUpBold /></ElIcon>
                </ElBacktop>
              </div>
            </section>

            <template v-for="(pane, index) in splitPanes" :key="pane.id">
              <div class="vsc-group-resizer" @mousedown="startResize($event, index)"></div>
              <section
                class="vsc-editor-group vsc-editor-group--split"
                :class="{ 'is-drop-target': dropGroupKey === String(index + 1) }"
                :style="{ flexGrow: pane.size }"
                @dragover="onGroupDragOver($event, index + 1)"
                @dragleave="onGroupDragLeave($event, index + 1)"
                @drop="onGroupDrop($event, index + 1)"
              >
                <div class="vsc-tabs">
                  <div class="vsc-tabs-scroll" @contextmenu.prevent="onTabsBarContextMenu">
                    <!-- 与主编辑组一致的标签栏：一格可以并排放多个标签 -->
                    <div
                      v-for="t in pane.tabs"
                      :key="paneTabKey(t)"
                      class="vsc-tab"
                      :class="{ 'is-active': pane.active === paneTabKey(t) }"
                      :title="paneTabTitle(t)"
                      draggable="true"
                      @click="activatePaneTab(pane, t)"
                      @mousedown.middle.prevent="closePaneTab(pane, t)"
                      @contextmenu.prevent.stop="onPaneTabCtxMenu($event, pane, t)"
                      @dragstart="onPaneTabDragStart($event, pane, t)"
                      @dragend="onTabDragEnd"
                    >
                      <ElIcon class="vsc-tab-icon">
                        <component :is="paneTabIcon(t)" />
                      </ElIcon>
                      <span class="vsc-tab-label">{{ paneTabTitle(t) }}</span>
                      <span v-if="t.dirty" class="vsc-tab-dot"></span>
                      <span class="vsc-tab-close" @click.stop="closePaneTab(pane, t)">
                        <ElIcon><Close /></ElIcon>
                      </span>
                    </div>
                  </div>
                  <div v-if="index === splitPanes.length - 1" class="vsc-tabs-actions">
                    <button class="vsc-icon-btn" title="向右拆分编辑器" @click="splitPaneRight(pane)">
                      <svg class="vsc-split-icon-svg" viewBox="0 0 16 16" aria-hidden="true">
                        <rect x="1.6" y="2.6" width="12.8" height="10.8" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.2" />
                        <line x1="8" y1="2.6" x2="8" y2="13.4" stroke="currentColor" stroke-width="1.2" />
                      </svg>
                    </button>
                  </div>
                </div>
                <div
                  class="vsc-editor-body"
                  :class="{ 'vsc-editor-body--flush': paneFillsEditor(pane) }"
                >
                  <!-- 所有标签常驻、只切显示，和主编辑组一样，切换不会丢滚动位置和未保存内容 -->
                  <template v-for="t in paneTabsOf(pane, 'file')" :key="'f:' + t.path">
                    <component
                      :is="FileManagerView"
                      v-if="FileManagerView"
                      v-show="pane.active === paneTabKey(t)"
                      :file-path="t.path"
                      :active="pane.active === paneTabKey(t)"
                      @dirty-change="(dirty) => (t.dirty = dirty)"
                    />
                  </template>
                  <template v-for="t in paneTabsOf(pane, 'db')" :key="'d:' + t.path">
                    <!-- 外面必须包一层 div：DbBrowser 的根是 Teleport，v-show 挂不到它上面 -->
                    <div v-show="pane.active === paneTabKey(t)" class="vsc-db-host">
                      <component
                        :is="DbBrowserView"
                        v-if="DbBrowserView"
                        :path="t.path"
                        embedded
                        @dirty-change="(dirty) => (t.dirty = dirty)"
                      />
                    </div>
                  </template>
                  <template v-for="t in paneTabsOf(pane, 'page')" :key="'p:' + t.pageId">
                    <component
                      :is="panePageView(t)"
                      v-show="pane.active === paneTabKey(t)"
                      v-bind="panePageProps(t)"
                    />
                  </template>
                  <!-- 运行输出标签：与顶部标签共用同一份数据 -->
                  <template v-for="t in paneTabsOf(pane, 'output')" :key="'o:' + t.tabId">
                    <div v-show="pane.active === paneTabKey(t)" class="vsc-output-host">
                      <RunOutputPanel
                        v-bind="paneOutputProps(t)"
                        @run="f5Shortcut(paneOutputProps(t).path || '')"
                        @update:tab="(v) => setPaneOutputTab(t, v)"
                      />
                    </div>
                  </template>
                </div>
              </section>
            </template>
          </div>
        </main>
      </div>

      <ElDrawer
        v-model="mobileMenuOpen"
        direction="ltr"
        size="240px"
        :with-header="false"
        :z-index="2000"
      >
        <div class="mobile-drawer-body">
          <div class="mobile-drawer-title">
            <span class="mobile-drawer-logo">Nebula</span>
            <ElButton circle text @click="mobileMenuOpen = false">
              <ElIcon><Close /></ElIcon>
            </ElButton>
          </div>
          <ElMenu
            ref="mobileMenuRef"
            class="mobile-menu"
            :default-active="activePage"
            @select="onMobileMenuSelect"
          >
            <ElMenuItem index="file-manager">
              <ElIcon><Files /></ElIcon>
              <template #title>资源管理器</template>
            </ElMenuItem>
            <template v-for="entry in navEntries" :key="entry.key">
              <ElSubMenu v-if="entry.type === 'group'" :index="entry.group.id">
                <template #title>
                  <ElIcon v-if="iconOf(entry.group.icon)"><component :is="iconOf(entry.group.icon)" /></ElIcon>
                  <span>{{ entry.group.title }}</span>
                </template>
                <ElMenuItem v-for="child in entry.children" :key="child.id" :index="child.id">
                  <ElIcon v-if="iconOf(child.icon)"><component :is="iconOf(child.icon)" /></ElIcon>
                  <template #title>{{ child.title }}</template>
                </ElMenuItem>
              </ElSubMenu>
              <ElMenuItem v-else :index="entry.item.id">
                <ElIcon v-if="iconOf(entry.item.icon)"><component :is="iconOf(entry.item.icon)" /></ElIcon>
                <template #title>{{ entry.item.title }}</template>
              </ElMenuItem>
            </template>
          </ElMenu>
          <div class="mobile-drawer-footer">
            <ElButton text @click="toggleTheme">
              <ElIcon>
                <Moon v-if="isDarkMode" />
                <Sunny v-else />
              </ElIcon>
              <span>{{ isDarkMode ? '浅色模式' : '深色模式' }}</span>
            </ElButton>
            <ElButton text @click="logout">
              <ElIcon><SwitchButton /></ElIcon>
              <span>退出登录</span>
            </ElButton>
          </div>
        </div>
      </ElDrawer>
    </div>
  </ElConfigProvider>

  <!-- 数据库文件不进文本编辑器：资源管理器 / 拖拽打开时直接给数据库浏览器 -->
  <component :is="DbBrowserView" v-if="DbBrowserView && dbBrowserVisible" :path="dbBrowserPath" @close="dbBrowserVisible = false" />
</template>

<script setup>
import {
  ref,
  computed,
  onMounted,
  onUnmounted,
  shallowRef,
  inject,
  provide,
  defineAsyncComponent,
  watch,
  reactive,
  nextTick,
  h,
} from 'vue'
import {
  Setting,
  Connection,
  ArrowUpBold,
  Sunny,
  Moon,
  Document,
  Menu,
  Close,
  SwitchButton,
  Odometer,
  Monitor,
  FolderOpened,
  ChatDotRound,
  Box,
  Cloudy,
  Delete,
  Grid,
  Files,
  Folder,
  ArrowRight,
  Refresh,
  Loading,
  UploadFilled,
  VideoPlay,
  Cpu,
  Timer,
  Promotion,
  Picture,
  Wallet,
  Money,
  Coin,
  CreditCard,
  Ticket,
  Goods,
  ShoppingCart,
  TrendCharts,
  DataAnalysis,
  PieChart,
  Histogram,
  VideoCamera,
  VideoCameraFilled,
  Film,
  Camera,
  Headset,
  Mic,
  Star,
  StarFilled,
  Notebook,
  Memo,
  Calendar,
  Clock,
  Bell,
  Lock,
  Key,
  User,
  UserFilled,
  Tools,
  House,
  Shop,
  Search,
  Edit,
  Link,
  Share,
  Download,
  Upload,
  InfoFilled,
  Warning,
  CircleCheck,
  QuestionFilled,
} from '@element-plus/icons-vue'
import { apiPost, onPush } from '@/api.js'
import { uploadFileTo } from '@/fileUpload.js'
import RunOutputPanel from '@/components/RunOutputPanel.vue'
import { useMobile } from '@/composables/useMobile.js'
import { isDbOpenable, dbMainPath } from '@/utils/dbFile.js'
import { copyTextToClipboard } from '@/utils/clipboard.js'
import { clearFileDraft, migrateFileDraft } from '@/fileDrafts.js'
import {
  createTempDic,
  ensureTempDic,
  isTempDicPage,
  retainTempDic,
  tempDicIdByRunPath,
  tempDicRunPath,
  tempDicTitle,
  tempDicTitleByRunPath,
} from '@/tempDic.js'
import {
  ideDebug,
  OUTPUT_TAB_DRAG_TYPE,
  breakpointsOf,
  addWatch,
  removeWatch,
  resume,
  runTempDicDoc,
  stopSession,
  selectFrame,
  keepProblemsFor,
  closePanel,
  setOutputTabPaths,
} from '@/ideDebug.js'

const DEFAULT_BG = ''
const { isMobile } = useMobile()

// ===== 数据库文件：不进文本编辑器，用数据库浏览器打开 =====
// 资源管理器 / 拖拽 / 右键「打开」都汇到 openFile()，在那里分流，
// 否则 data.db 会被当成普通文件读，只能显示「不支持在线编辑」。
const DbBrowserView = shallowRef(null)
const dbBrowserVisible = ref(false) // 仅移动端：没有标签栏，浮层才有「返回」
const dbBrowserPath = ref('')

function preloadDbBrowser() {
  if (DbBrowserView.value) return
  import('@/components/DbBrowser.vue')
    .then((m) => {
      DbBrowserView.value = m.default
    })
    .catch((e) => {
      console.error('加载数据库浏览器失败:', e)
      ElMessage.error('数据库浏览器加载失败: ' + (e.message || '未知错误'))
    })
}

// 数据库在桌面端也是一个编辑器标签：能和 main.n 并排对照，切走再切回来
// 已选的表、写了一半的 SQL 都还在（浮层一关就全丢了）。
// 主库和它的 -wal / -shm / -journal 共用一个 id，天然只会开一个标签。
function dbTabId(path) {
  return 'db:' + dbMainPath(path)
}

function openDbBrowser(path) {
  const main = dbMainPath(path)
  // 标签内容就是 DbBrowser 组件本身，模块没取回来时标签会是空白，先加载
  preloadDbBrowser()
  if (!isMobile.value) {
    const id = dbTabId(main)
    if (!tabById(id)) {
      openTabs.value.push({
        id,
        type: 'db',
        path: main,
        name: main.split('/').pop() || main,
        dirty: false,
      })
    }
    activateTab(id)
    return
  }
  dbBrowserPath.value = main
  dbBrowserVisible.value = true
}

// ===== SOLO 模式左侧常驻 AI 面板 =====
// 与数据库浏览器一样先取回模块再渲染：不用 defineAsyncComponent，
// 避免慢速隧道下异步组件回填时把整棵渲染树打断（表现为白屏）。
const AiChatView = shallowRef(null)
let aiChatLoading = false

function preloadAIChat() {
  if (AiChatView.value || aiChatLoading) return
  aiChatLoading = true
  import('@/views/AIChat.vue')
    .then((m) => {
      AiChatView.value = m.default
    })
    .catch((e) => {
      console.error('加载 AI 面板失败:', e)
    })
    .finally(() => {
      aiChatLoading = false
    })
}

// ===== 工作区状态持久化：打开的文件标签、拆分窗格、IDE/SOLO、资源管理器展开目录 =====
const WORKSPACE_STORAGE_KEY = 'nebula_workspace_state'

function readWorkspaceState() {
  try {
    const raw = localStorage.getItem(WORKSPACE_STORAGE_KEY)
    const data = raw ? JSON.parse(raw) : null
    return data && typeof data === 'object' ? data : {}
  } catch (e) {
    return {}
  }
}

const savedWorkspace = readWorkspaceState()
const savedExpandedDirList = Array.isArray(savedWorkspace.expandedDirs)
  ? savedWorkspace.expandedDirs.filter((p) => typeof p === 'string' && p)
  : []
// 首次加载资源管理器时用于恢复展开目录，之后以当前树为准
const pendingExpandedDirs = new Set(savedExpandedDirList)
let lastExpandedDirs = savedExpandedDirList

const bgImage = ref('')
const bgOpacity = ref(1)
const bgColor = ref('')
const bgBlobUrl = ref(null)
const emptyBgConfig = () => ({
  desktop: { light: { type: '', data: '' }, dark: { type: '', data: '' } },
  mobile: { light: { type: '', data: '' }, dark: { type: '', data: '' } },
})
const bgConfig = ref(emptyBgConfig())

function revokeBgBlob() {
  if (bgBlobUrl.value) {
    URL.revokeObjectURL(bgBlobUrl.value)
    bgBlobUrl.value = null
  }
}

// 按当前设备与主题渲染背景图
async function applyBgForTheme() {
  revokeBgBlob()
  const device = bgConfig.value[isMobile.value ? 'mobile' : 'desktop'] || {}
  const item = isDarkMode.value ? device.dark : device.light
  let loaded = false
  if (item && item.type && item.data) {
    if (item.type === 'local') {
      try {
        const res = await fetch(item.data)
        const blob = await res.blob()
        const blobUrl = URL.createObjectURL(blob)
        bgBlobUrl.value = blobUrl
        bgImage.value = `url(${blobUrl})`
        loaded = true
      } catch (e) {
        console.error('背景图加载失败，降级使用原值:', e)
        bgImage.value = `url(${item.data})`
        loaded = true
      }
    } else {
      bgImage.value = `url(${item.data})`
      loaded = true
    }
  }
  if (!loaded) {
    bgImage.value = DEFAULT_BG ? `url(${DEFAULT_BG})` : ''
    bgColor.value = item?.color || ''
  } else {
    bgColor.value = ''
  }
  const rawOpacity = item && item.opacity !== undefined && item.opacity !== null && item.opacity !== '' ? Number(item.opacity) : 100
  bgOpacity.value = Number.isFinite(rawOpacity) ? Math.min(1, Math.max(0, rawOpacity / 100)) : 1
}

function normalizeBgThemes(themes) {
  const source = themes || {}
  return {
    light: source.light || { type: '', data: '' },
    dark: source.dark || { type: '', data: '' },
  }
}

async function loadBg() {
  try {
    const data = await apiPost({ type: 'get_bg' })
    if (data) {
      bgConfig.value = {
        desktop: normalizeBgThemes(data.desktop),
        mobile: normalizeBgThemes(data.mobile),
      }
    }
  } catch (e) {
    console.error('加载自定义背景图失败:', e)
  }
  await applyBgForTheme()
}

provide('bgConfig', bgConfig)
provide('refreshBg', loadBg)

const isDarkMode = inject('isDarkMode')
const toggleTheme = inject('toggleTheme')

watch([isDarkMode, isMobile], applyBgForTheme)

const logout = inject('logout')

const mobileMenuOpen = ref(false)

// 桌面：活动栏选中的分组 / 页面，以及侧栏折叠状态
const activeSection = ref({ type: 'item', id: '' })
const sidebarCollapsed = ref(false)

// 侧栏宽度（拖动侧栏右边缘调整，记住上次宽度）
const SIDEBAR_MIN_WIDTH = 160
const SIDEBAR_MAX_WIDTH = 520

function clampSidebarWidth(width) {
  const w = Number(width)
  const base = Number.isFinite(w) && w > 0 ? w : 220
  return Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, base))
}

const sidebarWidth = ref(clampSidebarWidth(savedWorkspace.sidebarWidth))
let sidebarResize = null

function startSidebarResize(e) {
  if (e.button !== 0) return
  sidebarResize = { startX: e.clientX, startWidth: sidebarWidth.value }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onSidebarResizeMove)
  document.addEventListener('mouseup', stopSidebarResize)
  e.preventDefault()
}

function onSidebarResizeMove(e) {
  if (!sidebarResize) return
  sidebarWidth.value = clampSidebarWidth(sidebarResize.startWidth + (e.clientX - sidebarResize.startX))
}

function stopSidebarResize() {
  sidebarResize = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onSidebarResizeMove)
  document.removeEventListener('mouseup', stopSidebarResize)
}

// 工作区模式：ide = 文件编辑；solo = 文件编辑 + 左侧常驻 AI 面板（手机端没有左侧停靠区，直接进 SOLO）
const workspaceMode = ref(
  !isMobile.value && (savedWorkspace.workspaceMode === 'ide' || savedWorkspace.workspaceMode === 'solo')
    ? savedWorkspace.workspaceMode
    : isMobile.value
      ? 'solo'
      : 'ide',
)
provide('workspaceMode', workspaceMode)
// SOLO（AI 协作）依赖 pkg/AI协作 库：未确认安装前不显示入口，检测到没装时隐藏并退回 IDE
const aiCollaborationAvailable = ref(false)

async function loadAiCollaborationAvailable() {
  try {
    const data = await apiPost({ type: 'pkg_list' }, { noRetry: true })
    const libs = Array.isArray(data?.libs) ? data.libs : []
    aiCollaborationAvailable.value = libs.some((lib) => lib && lib.name === 'AI协作')
  } catch (e) {
    // 查询失败时保持隐藏：宁可晚一点出现，也不要在库缺失时露出打不开的入口
    console.error('检测 AI 协作库失败:', e)
    return
  }
  if (!aiCollaborationAvailable.value) {
    if (workspaceMode.value === 'solo') workspaceMode.value = 'ide'
    return
  }
  // 已安装且当前就是 SOLO：立刻预取 AI 面板，避免停靠区空着等模块
  if (workspaceMode.value === 'solo') preloadAIChat()
}

// 左侧 AI 面板宽度（拖动右侧分隔条调整）
// 停靠栏不能把编辑区挤成 0：窄窗口下自动收窄，给编辑区留出最小宽度。
const AI_DOCK_MIN_WIDTH = 360 // 任务列表 110 + 对话框 200，再窄就会裁掉对话区
const AI_DOCK_MAX_WIDTH = 900
const EDITOR_MIN_WIDTH = 320

function clampAiDockWidth(width) {
  const w = Number(width)
  const base = Number.isFinite(w) && w > 0 ? w : 520
  const chrome = 48 + (sidebarCollapsed.value ? 0 : sidebarWidth.value) + 1 + 5
  const max = Math.max(AI_DOCK_MIN_WIDTH, Math.min(AI_DOCK_MAX_WIDTH, window.innerWidth - chrome - EDITOR_MIN_WIDTH))
  return Math.min(max, Math.max(AI_DOCK_MIN_WIDTH, base))
}

const aiDockWidth = ref(clampAiDockWidth(520))
let aiDockResize = null

function startAiDockResize(e) {
  if (e.button !== 0) return
  aiDockResize = { startX: e.clientX, startWidth: aiDockWidth.value }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onAiDockResizeMove)
  document.addEventListener('mouseup', stopAiDockResize)
  e.preventDefault()
}

function onAiDockResizeMove(e) {
  if (!aiDockResize) return
  aiDockWidth.value = clampAiDockWidth(aiDockResize.startWidth + (e.clientX - aiDockResize.startX))
}

function stopAiDockResize() {
  aiDockResize = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onAiDockResizeMove)
  document.removeEventListener('mouseup', stopAiDockResize)
}

function onWorkspaceModeChange(mode) {
  workspaceMode.value = mode
  if (mode === 'solo') aiDockWidth.value = clampAiDockWidth(aiDockWidth.value)
  // AI 协作改为编辑区左侧常驻面板，不再占用顶部标签页
  const idx = openTabs.value.findIndex((t) => t.id === 'ai-chat')
  if (idx < 0) return
  const wasActive = activeTabId.value === 'ai-chat'
  openTabs.value.splice(idx, 1)
  if (!wasActive) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(DEFAULT_PAGE)
}

const pageTitleMap = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) {
    m[it.id] = it.title
  }
  return m
})

const pageTitle = computed(() => {
  if (isTempDicPage(activePage.value)) {
    return tempDicTitle(activePage.value) || '临时词库'
  }
  return pageTitleMap.value[activePage.value] || knownPageTitles.value[activePage.value] || 'Nebula'
})

const sidebarItems = computed(() => {
  const s = activeSection.value
  if (s.type === 'group') {
    const entry = navEntries.value.find((e) => e.type === 'group' && e.group.id === s.id)
    return entry ? entry.children : []
  }
  return (pluginMenus.value.items || [])
    .filter((it) => !it.group && !String(it.parent || '').trim())
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0))
})

// 侧栏菜单右键：带 docLib 的库菜单项（面板在 库面板菜单 里按 管理面板/文档/ 注入）可查看所属库文档
const navCtx = ref(null)
const NAV_CTX_MENU_WIDTH = 160
const NAV_CTX_MENU_HEIGHT = 60

// 菜单项所属库名：面板未给 docLib 的菜单项没有文档入口
function libNameOfMenuItem(item) {
  return String(item?.docLib || '').trim()
}

function onSidebarItemContextMenu(e, item) {
  const lib = libNameOfMenuItem(item)
  if (!lib) return
  e.preventDefault()
  e.stopPropagation()
  closeCtxMenu()
  closeTabCtxMenu()
  const x = Math.max(8, Math.min(e.clientX, window.innerWidth - NAV_CTX_MENU_WIDTH - 8))
  const y = Math.max(8, Math.min(e.clientY, window.innerHeight - NAV_CTX_MENU_HEIGHT - 8))
  navCtx.value = { lib, x, y }
  document.addEventListener('click', closeNavCtxMenu)
  document.addEventListener('keydown', onNavCtxKeydown)
  window.addEventListener('scroll', closeNavCtxMenu, true)
}

function closeNavCtxMenu() {
  navCtx.value = null
  document.removeEventListener('click', closeNavCtxMenu)
  document.removeEventListener('keydown', onNavCtxKeydown)
  window.removeEventListener('scroll', closeNavCtxMenu, true)
}

function onNavCtxKeydown(e) {
  if (e.key === 'Escape') closeNavCtxMenu()
}

function runNavCtxCommand(cmd) {
  const menu = navCtx.value
  closeNavCtxMenu()
  if (!menu) return
  if (cmd === 'docs') openPage(DOC_LIB_PREFIX + menu.lib)
}

// 移动端抽屉：分组得先张开，用户才能看到自己当前在哪个页面。
// ElMenu 没有受控的 openeds，只能在每次打开抽屉时按当前页把祖先项 open 一遍。
const mobileMenuRef = ref(null)
const mobileOpeneds = computed(() => {
  const out = []
  for (const e of navEntries.value) {
    if (e.type !== 'group') continue
    if (e.children.some((it) => it.id === activePage.value)) out.push(e.group.id)
  }
  return out
})
watch(mobileMenuOpen, (open) => {
  if (!open) return
  nextTick(() => {
    for (const k of mobileOpeneds.value) mobileMenuRef.value?.open?.(k)
  })
})

// 侧栏「资源管理器」：树形浏览，点击文件夹展开 / 收起，点击文件在顶部标签页打开
const fileExplorer = reactive({ path: '', root: '', tree: [], loading: false })
provide('fileExplorer', fileExplorer)
provide('refreshFileExplorer', () => loadFileExplorer())

function normalizeEntries(entries) {
  return (entries || []).map((e) => ({
    name: e.name,
    path: e.path,
    abs: e.abs || '',
    dir: e.dir,
    children: null,
    expanded: false,
    loading: false,
  }))
}

async function fetchEntries(path) {
  const data = await apiPost({ type: 'file_list', data: { path } })
  if (data?.root) fileExplorer.root = data.root
  return normalizeEntries(data?.entries)
}

// 记录已展开的目录，刷新时按原状态重建
function collectExpanded(nodes, set = new Set()) {
  for (const n of nodes || []) {
    if (n.dir && n.expanded) {
      set.add(n.path)
      collectExpanded(n.children, set)
    }
  }
  return set
}

async function restoreExpanded(nodes, expanded) {
  for (const n of nodes) {
    if (!n.dir || !expanded.has(n.path)) continue
    try {
      n.children = await fetchEntries(n.path)
      n.expanded = true
      await restoreExpanded(n.children, expanded)
    } catch (e) {
      console.error('加载文件列表失败:', e)
    }
  }
}

// 树结构指纹：只比对目录名 / 层级 / 展开状态，内容变化的文件不影响树。
function fileTreeSignatureOf(nodes) {
  return JSON.stringify(
    (nodes || []).map((n) => [
      n.name,
      n.path,
      n.dir,
      n.expanded,
      n.dir && n.expanded ? fileTreeSignatureOf(n.children) : '',
    ]),
  )
}

let fileTreeSignature = ''

function applyFileTree(tree) {
  fileExplorer.tree = tree
  fileTreeSignature = fileTreeSignatureOf(tree)
  saveWorkspaceState()
}

async function loadFileExplorer() {
  // 首次加载时恢复上次展开的目录，之后沿用当前树的展开状态
  const expanded = fileExplorer.tree.length ? collectExpanded(fileExplorer.tree) : new Set(pendingExpandedDirs)
  fileExplorer.loading = true
  try {
    const tree = await fetchEntries('')
    await restoreExpanded(tree, expanded)
    applyFileTree(tree)
  } catch (e) {
    console.error('加载文件列表失败:', e)
    fileTreeSignature = ''
    fileExplorer.tree = []
  } finally {
    fileExplorer.loading = false
    if (fileExplorer.tree.length) pendingExpandedDirs.clear()
    saveWorkspaceState()
  }
}

// 资源管理器静默刷新：服务端目录监视推送 file_changed（AI / 外部编辑器 / 其他进程改动都能覆盖），
// 只重取根目录与已展开目录；结构没变就不替换，避免无谓重渲染、丢失滚动位置。
let fileTreeRefreshing = false
let fileTreePending = false

async function refreshFileExplorerSilently() {
  if (fileTreeRefreshing || fileExplorer.loading) {
    // 刷新过程中又来了变化：结束后再补一次，避免漏掉。
    fileTreePending = true
    return
  }
  fileTreeRefreshing = true
  try {
    const expanded = collectExpanded(fileExplorer.tree)
    const tree = await fetchEntries('')
    await restoreExpanded(tree, expanded)
    if (fileTreeSignatureOf(tree) !== fileTreeSignature) {
      applyFileTree(tree)
      // 当前浏览的目录被删掉时回到根目录，避免后续拖拽 / 上传落到不存在的路径。
      if (fileExplorer.path && !findTreeNode(tree, fileExplorer.path)) fileExplorer.path = ''
    }
  } catch (e) {
    // 网络抖动 / 运行调试占用连接时忽略，下一次推送再刷新
  } finally {
    fileTreeRefreshing = false
    if (fileTreePending) {
      fileTreePending = false
      refreshFileExplorerSilently()
    }
  }
}

// 按展开状态拍平成可见行，depth 用于缩进
const visibleFileEntries = computed(() => {
  const out = []
  const walk = (nodes, depth) => {
    for (const n of nodes || []) {
      out.push({ node: n, depth })
      if (n.dir && n.expanded) walk(n.children, depth + 1)
    }
  }
  walk(fileExplorer.tree, 0)
  return out
})

async function toggleDir(node) {
  if (node.expanded) {
    node.expanded = false
    fileTreeSignature = fileTreeSignatureOf(fileExplorer.tree)
    saveWorkspaceState()
    return
  }
  fileExplorer.path = node.path
  node.expanded = true
  // 展开时总是重读目录：外部进程 / AI 可能在收起期间新增或删除文件，
  // 复用旧 children 会让资源管理器一直显示过期内容。
  node.loading = true
  try {
    node.children = await fetchEntries(node.path)
  } catch (e) {
    console.error('加载文件列表失败:', e)
    node.children = []
  } finally {
    node.loading = false
    fileTreeSignature = fileTreeSignatureOf(fileExplorer.tree)
    saveWorkspaceState()
  }
}

function onExplorerEntry(entry) {
  if (entry.dir) {
    toggleDir(entry)
    return
  }
  openFile(entry.path)
}

// 资源管理器条目拖到库页面（如关联启动）时携带工作区相对路径
const EXPLORER_DRAG_TYPE = 'application/x-nebula-workspace-path'

function onExplorerEntryDragStart(e, node) {
  if (!e || !e.dataTransfer || !node) return
  const path = node.path || ''
  // 同时挂到父窗口全局与 localStorage：同源 iframe 页面即使拿不到自定义 MIME 也能读到路径
  try {
    window.__nebulaExplorerDragPath = path
  } catch (err) {}
  try {
    localStorage.setItem('nebulaExplorerDragPath', path)
  } catch (err) {}
  e.dataTransfer.effectAllowed = 'copy'
  try {
    e.dataTransfer.setData(EXPLORER_DRAG_TYPE, path)
  } catch (err) {}
  try {
    e.dataTransfer.setData('text/plain', path)
  } catch (err) {}
}

function onExplorerEntryDragEnd() {
  try {
    window.__nebulaExplorerDragPath = ''
  } catch (err) {}
  try {
    localStorage.removeItem('nebulaExplorerDragPath')
  } catch (err) {}
}

// 侧栏「资源管理器」拖拽上传：拖到文件夹上传到该目录，拖到空白处上传到应用目录根
const filesDragActive = ref(false)
const filesDropPath = ref('')
const uploadState = ref(null)
let filesDragDepth = 0

function hasDraggedFiles(e) {
  const types = e.dataTransfer && e.dataTransfer.types
  return !!types && Array.from(types).includes('Files')
}

function resetFilesDrag() {
  filesDragDepth = 0
  filesDragActive.value = false
  filesDropPath.value = ''
}

function onFilesDragEnter(e) {
  if (!hasDraggedFiles(e)) return
  filesDragDepth++
  filesDragActive.value = true
}

function onFilesDragLeave(e) {
  if (!hasDraggedFiles(e)) return
  filesDragDepth--
  if (filesDragDepth <= 0) resetFilesDrag()
}

function onFilesRootDragOver(e) {
  if (!hasDraggedFiles(e)) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
  filesDropPath.value = ''
}

function onEntryDragOver(e, node) {
  if (!node.dir || !hasDraggedFiles(e)) return
  e.preventDefault()
  e.stopPropagation()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
  filesDropPath.value = node.path
}

function onFilesRootDrop(e) {
  if (!hasDraggedFiles(e)) return
  e.preventDefault()
  resetFilesDrag()
  const files = e.dataTransfer && e.dataTransfer.files
  if (files && files.length) uploadDroppedFiles(files, '')
}

function onEntryDrop(e, node) {
  if (!node.dir || !hasDraggedFiles(e)) return
  e.preventDefault()
  e.stopPropagation()
  resetFilesDrag()
  const files = e.dataTransfer && e.dataTransfer.files
  if (files && files.length) uploadDroppedFiles(files, node.path)
}

const filesDropLabel = computed(() => {
  if (!filesDropPath.value) return '上传到应用目录'
  const parts = filesDropPath.value.split('/').filter(Boolean)
  return `上传到 ${parts[parts.length - 1] || '应用目录'}`
})

function findTreeNode(nodes, path) {
  for (const n of nodes || []) {
    if (n.path === path) return n
    const found = findTreeNode(n.children, path)
    if (found) return found
  }
  return null
}

// 拖拽上传：逐文件上传到指定目录，已存在的文件先确认覆盖
async function uploadDroppedFiles(files, dir) {
  const list = Array.from(files || [])
  if (!list.length) return
  let existing = new Set()
  try {
    const data = await apiPost({ type: 'file_list', data: { path: dir } })
    existing = new Set((data?.entries || []).filter((e) => !e.dir).map((e) => e.name))
  } catch (e) {
    console.error('读取目录失败:', e)
  }
  const picked = []
  for (const file of list) {
    if (!existing.has(file.name)) {
      picked.push(file)
      continue
    }
    try {
      await ElMessageBox.confirm(`文件「${file.name}」已存在，是否覆盖？`, '上传文件', {
        confirmButtonText: '覆盖',
        cancelButtonText: '取消',
        type: 'warning',
      })
      picked.push(file)
    } catch (e) {
      // 用户取消覆盖，跳过该文件
    }
  }
  if (!picked.length) return
  let success = 0
  try {
    for (const file of picked) {
      uploadState.value = { name: file.name, percent: 0 }
      try {
        await uploadFileTo(file, dir, (percent) => {
          uploadState.value = { name: file.name, percent }
        })
        success++
      } catch (e) {
        console.error(`上传 ${file.name} 失败:`, e)
        ElMessage.error(`上传 ${file.name} 失败: ` + (e.message || '未知错误'))
      }
    }
  } finally {
    uploadState.value = null
  }
  if (!success) return
  ElMessage.success(`上传成功 ${success} 个文件`)
  await loadFileExplorer()
  if (!dir) return
  const node = findTreeNode(fileExplorer.tree, dir)
  if (node && node.dir && !node.expanded) toggleDir(node)
}

// 侧栏「资源管理器」右键菜单
const ctxMenu = ref(null)
const ctxFileInput = ref(null)
let ctxUploadDir = ''
const CTX_MENU_WIDTH = 160
const CTX_MENU_HEIGHT = 340

function openCtxMenu(e, node) {
  closeTabCtxMenu()
  closeNavCtxMenu()
  const x = Math.max(8, Math.min(e.clientX, window.innerWidth - CTX_MENU_WIDTH - 8))
  const y = Math.max(8, Math.min(e.clientY, window.innerHeight - CTX_MENU_HEIGHT - 8))
  ctxMenu.value = { node, x, y }
  document.addEventListener('click', closeCtxMenu)
  document.addEventListener('keydown', onCtxKeydown)
  window.addEventListener('scroll', closeCtxMenu, true)
}

function closeCtxMenu() {
  ctxMenu.value = null
  document.removeEventListener('click', closeCtxMenu)
  document.removeEventListener('keydown', onCtxKeydown)
  window.removeEventListener('scroll', closeCtxMenu, true)
}

function onCtxKeydown(e) {
  if (e.key === 'Escape') closeCtxMenu()
}

function onEntryContextMenu(e, node) {
  openCtxMenu(e, node)
}

function onFilesContextMenu(e) {
  openCtxMenu(e, null)
}

// 目录变更后同步已打开的文件标签
function updateTabsAfterPathChange(oldPath, newPath) {
  for (const tab of openTabs.value) {
    if (tab.type === 'page') continue
    let next = null
    if (tab.path === oldPath) next = newPath
    else if (tab.path.startsWith(oldPath + '/')) next = newPath + tab.path.slice(oldPath.length)
    if (!next) continue
    const wasActive = activeTabId.value === tab.id
    if (tab.type === 'file') migrateFileDraft(tab.path, next)
    tab.path = next
    if (tab.type === 'output') {
      tab.name = '输出 · ' + (next.split('/').pop() || next)
      tab.id = 'output:' + next
    } else {
      tab.name = next.split('/').pop() || next
      tab.id = tab.type === 'db' ? dbTabId(next) : fileTabId(next)
    }
    if (wasActive) activeTabId.value = tab.id
  }
  // 拆分窗格里的同名标签也要跟着改路径，否则重命名后窗格指向旧文件
  for (const pane of splitPanes.value) {
    for (const t of pane.tabs) {
      if (t.kind === 'page') continue
      let next = null
      if (t.path === oldPath) next = newPath
      else if (t.path.startsWith(oldPath + '/')) next = newPath + t.path.slice(oldPath.length)
      if (!next) continue
      const oldKey = paneTabKey(t)
      if (t.kind === 'file') migrateFileDraft(t.path, next)
      t.path = next
      if (t.kind === 'output') {
        t.name = '输出 · ' + (next.split('/').pop() || next)
        t.tabId = 'output:' + next
      } else {
        t.name = next.split('/').pop() || next
      }
      if (pane.active === oldKey) pane.active = paneTabKey(t)
    }
  }
}

// 清除不再被任何标签引用的词库草稿
function clearUnusedFileDraft(path) {
  if (!path) return
  const stillOpen =
    openTabs.value.some((t) => t.type === 'file' && t.path === path) ||
    splitPanes.value.some((p) => p.tabs.some((t) => t.kind === 'file' && t.path === path))
  if (!stillOpen) clearFileDraft(path)
}

// 关闭被删除路径下的文件标签
function closeTabsUnder(path) {
  const draftPaths = new Set()
  for (const p of splitPanes.value) {
    for (const t of p.tabs) {
      if (t.kind === 'file' && (t.path === path || t.path.startsWith(path + '/'))) draftPaths.add(t.path)
    }
  }
  for (const t of openTabs.value) {
    if (t.type === 'file' && (t.path === path || t.path.startsWith(path + '/'))) draftPaths.add(t.path)
  }
  closeSplitPanesOf(path)
  const closing = openTabs.value.filter(
    (t) => t.type !== 'page' && (t.path === path || t.path.startsWith(path + '/')),
  )
  if (!closing.length) {
    for (const p of draftPaths) clearUnusedFileDraft(p)
    return
  }
  const activeClosed = closing.some((t) => t.id === activeTabId.value)
  openTabs.value = openTabs.value.filter((t) => !closing.includes(t))
  for (const p of draftPaths) clearUnusedFileDraft(p)
  if (!activeClosed) return
  const next = openTabs.value[openTabs.value.length - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

async function expandDirPath(dir) {
  if (!dir) return
  const node = findTreeNode(fileExplorer.tree, dir)
  if (node && node.dir && !node.expanded) await toggleDir(node)
}

async function createCtxEntry(dir, isDir) {
  const label = isDir ? '文件夹' : '文件'
  let value
  try {
    ;({ value } = await ElMessageBox.prompt(`请输入${label}名`, `新建${label}`, {
      confirmButtonText: '创建',
      cancelButtonText: '取消',
      inputValidator: (v) => {
        const t = (v || '').trim()
        if (!t) return `请输入${label}名`
        if (t.includes('/') || t.includes('\\')) return '名称不能包含路径分隔符'
        return true
      },
    }))
  } catch (e) {
    return
  }
  const name = value.trim()
  const path = dir ? dir + '/' + name : name
  try {
    if (isDir) await apiPost({ type: 'file_mkdir', data: { path } })
    else await apiPost({ type: 'file_create', data: { path, content: '' } })
    ElMessage.success(`${label}已创建`)
    await loadFileExplorer()
    await expandDirPath(isDir ? path : dir)
  } catch (e) {
    console.error(`创建${label}失败:`, e)
    ElMessage.error(`创建${label}失败: ` + (e.message || '未知错误'))
  }
}

async function renameCtxEntry(node) {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt('请输入新的名称', '重命名', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      inputValue: node.name,
      inputValidator: (v) => {
        const t = (v || '').trim()
        if (!t) return '名称不能为空'
        if (t === '.' || t === '..' || t.includes('/') || t.includes('\\')) return '名称不能包含路径分隔符'
        return true
      },
    }))
  } catch (e) {
    return
  }
  const newName = value.trim()
  if (!newName || newName === node.name) return
  const parent = node.path.includes('/') ? node.path.slice(0, node.path.lastIndexOf('/')) : ''
  const newPath = parent ? parent + '/' + newName : newName
  try {
    await apiPost({ type: 'file_rename', data: { path: node.path, newName } })
    ElMessage.success('重命名成功')
    updateTabsAfterPathChange(node.path, newPath)
    await loadFileExplorer()
    await expandDirPath(parent)
  } catch (e) {
    console.error('重命名失败:', e)
    ElMessage.error('重命名失败: ' + (e.message || '未知错误'))
  }
}

async function deleteCtxEntry(node) {
  const label = node.dir ? '文件夹' : '文件'
  const tip = node.dir ? '其内部所有内容都会被删除，' : ''
  try {
    await ElMessageBox.confirm(`确定删除${label}「${node.name}」吗？${tip}此操作不可恢复`, `删除${label}`, {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'file_delete', data: { path: node.path } })
    ElMessage.success('已删除')
    closeTabsUnder(node.path)
    await loadFileExplorer()
  } catch (e) {
    console.error(`删除${label}失败:`, e)
    ElMessage.error(`删除${label}失败: ` + (e.message || '未知错误'))
  }
}

// 复制条目路径：relative 为真复制工作区相对路径，否则复制磁盘绝对路径。
async function copyCtxPath(node, relative) {
  const text = relative ? node.path || '' : node.abs || ''
  if (!text) {
    ElMessage.error(relative ? '相对路径为空' : '无法获取绝对路径')
    return
  }
  const ok = await copyTextToClipboard(text)
  if (!ok) {
    ElMessage.error('复制失败')
    return
  }
  ElMessage.success(relative ? '已复制相对路径' : '已复制路径')
}

async function runCtxCommand(cmd) {
  const menu = ctxMenu.value
  closeCtxMenu()
  if (!menu) return
  const node = menu.node
  const dir = node && node.dir ? node.path : ''
  if (cmd === 'open') {
    if (node && !node.dir) openFile(node.path)
  } else if (cmd === 'refresh') {
    loadFileExplorer()
  } else if (cmd === 'new-file') {
    await createCtxEntry(dir, false)
  } else if (cmd === 'new-dir') {
    await createCtxEntry(dir, true)
  } else if (cmd === 'upload') {
    ctxUploadDir = dir
    ctxFileInput.value?.click()
  } else if (cmd === 'copy-path') {
    if (node) await copyCtxPath(node, false)
  } else if (cmd === 'copy-rel-path') {
    if (node) await copyCtxPath(node, true)
  } else if (cmd === 'rename') {
    if (node) await renameCtxEntry(node)
  } else if (cmd === 'delete') {
    if (node) await deleteCtxEntry(node)
  }
}

async function onCtxFileInputChange(e) {
  const files = e.target.files
  const dir = ctxUploadDir
  ctxUploadDir = ''
  e.target.value = ''
  if (files && files.length) await uploadDroppedFiles(files, dir)
}

// 活动栏固定前两项为资源管理器、运行和调试，后面是插件登记的页面 / 分组
const FILES_ENTRY = { type: 'files', key: 'files', id: 'files', title: '资源管理器', icon: 'Files' }
const RUN_ENTRY = { type: 'run', key: 'run', id: 'run', title: '运行和调试', icon: 'VideoPlay' }

// 左侧「运行和调试」：对当前文件标签发起运行
const runRequest = ref(null)
let runSeq = 0
provide('runRequest', runRequest)

// 运行一个目标：词库文件路径，或临时词库的页面 id。
// 输出标签里按 F5 传进来的就是它对应的源，所以「在输出窗口按 F5」跑的是产生这份输出的东西。
function runTarget(path) {
  if (!path) return
  // 临时词库是内存页：页面开着就交给它自己的编辑器（保留防抖与调试状态），
  // 焦点在它的输出标签上时编辑器已卸载，只能直接跑内存文档
  if (isTempDicPage(path)) {
    if (activeTabId.value === path) runRequest.value = { path, seq: ++runSeq, done: false }
    else runTempDicDoc(path)
    return
  }
  if (!/\.(n|wn)$/i.test(path)) return
  // 临时词库的输出标签带的是内存虚拟路径：按它反查页面，直接跑内存里的源码
  const tempId = tempDicIdByRunPath(path)
  if (tempId) {
    runTempDicDoc(tempId)
    return
  }
  // 源文件标签可能已经被关掉：先挂回来，等编辑器就位再发运行请求
  if (!tabById(fileTabId(path))) {
    openFile(path)
    nextTick(() => runTarget(path))
    return
  }
  runRequest.value = { path, seq: ++runSeq, done: false }
}

function runActiveFile() {
  runTarget(activeRunTarget.value)
}

// F5 语义（与 VSCode 一致）：暂停时继续，空闲时运行，运行中忽略。
// window 上的 F5 和「预览页 iframe 里的 F5」共用这一条，避免两条入口行为分叉。
function f5Shortcut(path) {
  if (ideDebug.session === 'paused') {
    resume('continue')
    return
  }
  if (ideDebug.session !== 'idle') return
  if (path) runTarget(path)
  else runActiveFile()
}

// ===== 运行和调试侧栏：一键打开调试词库 =====
// private/debug.n 是本地调试词库，全新数据目录里它还不存在，
// 这里顺手建一份带 main 触发词的最小词库：打开就能 F5 跑出结果，也能直接点行号下断点。
const DEBUG_DIC_PATH = 'private/debug.n'
const DEBUG_DIC_TEMPLATE = [
  '',
  '// 调试词库：改这里，F5 直接跑；点行号左侧下断点，命中后右侧「变量」里看现场',
  '[函数]main',
  '输出:调试词库已运行',
  '$打印 %输出%$',
  '%输出%',
  '',
].join('\n')

async function openDebugDic() {
  // 已经打开过就直接切过去，不再发创建请求
  const id = fileTabId(DEBUG_DIC_PATH)
  if (tabById(id)) {
    activateTab(id)
    return
  }
  // 资源管理器里已经有这个文件时直接打开，省掉一次往返
  if (findTreeNode(fileExplorer.tree, DEBUG_DIC_PATH)) {
    openFile(DEBUG_DIC_PATH)
    return
  }
  try {
    // 已存在时后端返回「文件已存在」，必须关掉自动重试（否则会按 1s/2s/4s 重试，点一次要等 7 秒）；
    // 写文件本身会自动创建父目录，不需要先建 private。
    const res = await apiPost(
      {
        type: 'file_create',
        data: { path: DEBUG_DIC_PATH, content: DEBUG_DIC_TEMPLATE },
      },
      { noRetry: true },
    )
    if (res && res.error && res.error !== '文件已存在') {
      ElMessage.error('创建调试词库失败：' + res.error)
    }
  } catch (e) {
    if (!String(e?.message || '').includes('已存在')) {
      console.error('创建调试词库失败:', e)
    }
  }
  openFile(DEBUG_DIC_PATH)
}

// 临时词库：源码只存浏览器，不产生本地文件，标签里直接编辑 / 运行。
// 每次点击都新建一份，之前打开的临时词库标签会保留。
function openTempDic() {
  openPage(createTempDic())
}

// 临时网页词库：与临时词库一样只存浏览器，扩展名为 .wn
function openTempWebDic() {
  openPage(createTempDic(undefined, 'wn'))
}

// ===== 运行和调试侧栏：断点 / 变量 / 调用堆栈 / 监视 =====
// 状态全部在 ideDebug.js（与编辑区底部面板共用），这里只做展示与按钮转发。
const dbgSections = ref({ bps: true, vars: true, stack: true, watch: true })
const dbgWatchInput = ref('')
const dbgCollapsed = ref({})

function toggleDbgSection(key) {
  dbgSections.value = { ...dbgSections.value, [key]: !dbgSections.value[key] }
}

function toggleDbgNode(id) {
  dbgCollapsed.value = { ...dbgCollapsed.value, [id]: !dbgCollapsed.value[id] }
}

const dbgFilePath = computed(() => {
  if (isTempDicActive.value) return tempDicTitle(activePage.value) || '临时词库'
  return ideDebug.path || activeFilePath.value || ''
})
// 断点按执行路径存：临时词库显示标题，但断点要落到它的虚拟路径上
const dbgBreakpointPath = computed(() => {
  if (isTempDicActive.value) return tempDicRunPath(activePage.value)
  return ideDebug.path || activeFilePath.value || ''
})
const dbgBreakpoints = computed(() => breakpointsOf(dbgBreakpointPath.value))

// 「变量」标题右侧显示正在执行的函数名：函数作用域分组由后端按帧名命名，
// 切换栈帧时 scopes 会重新拉取，这里跟着取第一组。
const dbgFuncName = computed(() => {
  const funcScope = (ideDebug.scopes || []).find((scope) => scope.key === 'func')
  if (funcScope) return String(funcScope.name || '')
  const frames = ideDebug.frames || []
  const current = frames.find((frame) => frame.id === ideDebug.frameId) || frames[0]
  return current ? String(current.name || '') : ''
})

const dbgVarRows = computed(() => {
  const rows = []
  const walk = (nodes, depth, prefix) => {
    for (const node of nodes || []) {
      const id = prefix + '/' + String(node.name ?? '')
      rows.push({
        id,
        name: String(node.name ?? ''),
        value: String(node.v ?? ''),
        type: String(node.type || ''),
        depth,
        hasChildren: !!(node.children && node.children.length),
      })
      if (node.children && node.children.length && !dbgCollapsed.value[id]) {
        walk(node.children, depth + 1, id)
      }
    }
  }
  for (const scope of ideDebug.scopes || []) {
    const key = String(scope.key || scope.name || '')
    rows.push({
      id: 'scope:' + key,
      scope: true,
      name: scope.name,
      count: (scope.vars || []).length,
      collapsed: !!dbgCollapsed.value['scope:' + key],
    })
    if (!dbgCollapsed.value['scope:' + key]) walk(scope.vars, 0, key)
  }
  return rows
})

function dbgAddWatch() {
  const text = dbgWatchInput.value.trim()
  if (!text) return
  addWatch(text)
  dbgWatchInput.value = ''
}

function dbgWatchText(expr) {
  const hit = ideDebug.watchValues[expr]
  if (!hit) return ideDebug.session === 'paused' ? '…' : '未求值'
  return hit.error ? hit.error : hit.value
}

// 桌面活动栏不再单列 AI协作（SOLO 模式下在编辑区左侧常驻）
const activityEntries = computed(() => [FILES_ENTRY, RUN_ENTRY, ...navEntries.value])

// 已打开的标签：功能页与文件共用一条顶部标签栏（顺序即打开顺序）
// { id, type: 'page' | 'file', path?, name?, dirty? }
const openTabs = ref([])
const activeTabId = ref('')

function tabById(id) {
  return openTabs.value.find((t) => t.id === id) || null
}

const fileTabs = computed(() => openTabs.value.filter((t) => t.type === 'file'))

const dbTabs = computed(() => openTabs.value.filter((t) => t.type === 'db'))

// 运行输出标签：由编辑区底部调试面板拖到标签栏生成
const outputTabs = computed(() => openTabs.value.filter((t) => t.type === 'output'))

const activeTabIsFile = computed(() => tabById(activeTabId.value)?.type === 'file')

// 文件 / 数据库 / 运行输出标签都占满整个编辑区，页面标签才是内嵌视图
const activeTabIsEditor = computed(() => {
  const type = tabById(activeTabId.value)?.type
  return type === 'file' || type === 'db' || type === 'output'
})

// 任何标签都能向右拆分：运行输出没有编辑器内容，但拆到右侧正好边写代码边盯输出，
// 所以按钮不再按标签类型隐藏（隐藏会让人以为功能没了）
const canSplitActiveTab = computed(() => !!tabById(activeTabId.value))

function fileTabId(path) {
  return 'file:' + path
}

// 打开文件标签：已打开则激活，否则新建；line > 0 时让文件编辑器跳转到该行。
// 数据库（含 -wal / -shm 附属文件）不进文本编辑器：文本方式读出来只有二进制提示，
// 走数据库标签才是用户真正想看的表和数据。
function openFile(path, line) {
  if (isDbOpenable(path)) {
    openDbBrowser(path)
    return
  }
  const id = fileTabId(path)
  let tab = tabById(id)
  if (!tab) {
    tab = {
      id,
      type: 'file',
      path,
      name: path.split('/').pop() || path,
      dirty: false,
      revealLine: 0,
      revealToken: 0,
    }
    openTabs.value.push(tab)
  }
  const target = Number(line) || 0
  if (target > 0) {
    tab.revealLine = target
    tab.revealToken = (tab.revealToken || 0) + 1
  }
  activateTab(id)
}

// 激活标签：页面标签切换视图，文件标签由文件编辑器渲染
function activateTab(id) {
  const tab = tabById(id)
  if (!tab) return
  activeTabId.value = id
  if (tab.type === 'page') applyPage(tab.id)
  else {
    activePage.value = id
    clearPageFromUrl()
    // 输出标签只展示运行快照，不去改动当前调试会话的诊断
    if (tab.type !== 'output') keepProblemsFor(tab.path)
  }
  nextTick(scrollActiveTabIntoView)
}

// 打开的文件多了以后标签栏会横向溢出，新标签默认藏在右边看不见：
// 激活哪个就把它滚进视野（只动标签栏，不碰编辑区滚动）
function scrollActiveTabIntoView() {
  const scroller = document.querySelector('.vsc-tabs-scroll')
  if (!scroller) return
  const el = scroller.querySelector('.vsc-tab.is-active')
  if (!el) return
  // 用 rect 差值算，offsetLeft 的参照系不一定是滚动容器
  const box = scroller.getBoundingClientRect()
  const rect = el.getBoundingClientRect()
  if (rect.left < box.left) scroller.scrollLeft -= box.left - rect.left
  else if (rect.right > box.right) scroller.scrollLeft += rect.right - box.right
}

const pageMeta = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) m[it.id] = it
  return m
})

function tabTitle(id) {
  const tab = tabById(id)
  if (tab && tab.name) return tab.name
  return pageMeta.value[id]?.title || pageTitleMap.value[id] || knownPageTitles.value[id] || id
}

function pageIcon(id) {
  return iconOf(pageMeta.value[id]?.icon)
}

function tabIcon(id) {
  const tab = tabById(id)
  if (tab && tab.type === 'file') return Document
  if (tab && tab.type === 'db') return Grid
  if (tab && tab.type === 'output') return Monitor
  // 临时词库按文件标签展示图标
  if (isTempDicPage(id)) return Document
  // 单库文档标签也用文档图标
  if (isDocLibPage(id)) return Document
  return pageIcon(id)
}

// 向右拆分：右侧可无限添加的编辑组。每个组和主标签栏一样是「标签组」，
// 能并排放多个标签（文件 / 数据库 / 页面 / 运行输出），不再是「一格一个文件」。
// 窗格：{ id, size, active, tabs: [{ kind, path, pageId, customUrl, name, dirty, tabId }] }
let splitSeq = 0

// 标签在窗格里的唯一标识：文件/库看路径，页面看 pageId，运行输出看来源标签
function paneTabKey(t) {
  if (t.kind === 'file' || t.kind === 'db') return 'f:' + t.path
  if (t.kind === 'page') return 'p:' + t.pageId
  return 'o:' + (t.tabId || t.path)
}

function normalizePaneTab(raw) {
  if (!raw || typeof raw !== 'object') return null
  const path = String(raw.path || '')
  const pageId = String(raw.pageId || '')
  const customUrl = String(raw.customUrl || '')
  if (!path && !pageId) return null
  let kind = raw.kind
  if (kind !== 'page' && kind !== 'db' && kind !== 'file') {
    kind = path && isDbOpenable(path) ? 'db' : 'file'
  }
  if (kind === 'file' && isDbOpenable(path)) kind = 'db'
  if (kind === 'db' && !path) kind = 'file'
  return {
    kind,
    path,
    pageId,
    customUrl,
    name: String(raw.name || ''),
    dirty: false,
    tabId: '',
  }
}

// 兼容旧版持久化：一个窗格只存了 kind/path/pageId，没有 tabs 数组
const savedSplitPanes = Array.isArray(savedWorkspace.splitPanes) ? savedWorkspace.splitPanes : []
const splitPanes = ref(
  savedSplitPanes
    .map((p) => {
      const rawTabs = Array.isArray(p?.tabs) ? p.tabs : [p]
      const tabs = rawTabs.map(normalizePaneTab).filter(Boolean)
      if (!tabs.length) return null
      const keys = tabs.map(paneTabKey)
      return {
        id: 'split:' + ++splitSeq,
        tabs,
        active: keys.includes(p.active) ? p.active : keys[0],
        size: Number(p?.size) > 0 ? Number(p.size) : 1,
      }
    })
    .filter(Boolean),
)
// 主编辑组的宽度权重（拆分时可拖动调整，所有组按权重分配宽度）
const mainSize = ref(Number(savedWorkspace.mainSize) > 0 ? Number(savedWorkspace.mainSize) : 1)

// 有输出标签（顶部或拆分窗格）就说明这个文件的输出已经在标签页里：
// 运行 / 调试只更新标签，底部面板不再弹出
watch(
  () => [
    ...outputTabs.value.map((t) => t.path),
    ...splitPanes.value.flatMap((p) =>
      p.tabs.filter((t) => t.kind === 'output').map((t) => t.path),
    ),
  ].filter(Boolean),
  (paths) => setOutputTabPaths(paths),
  { immediate: true },
)

const activeFilePath = computed(() => tabById(activeTabId.value)?.path || '')
// 临时词库是页面标签，但运行行为与词库文件一致
const isTempDicActive = computed(() => isTempDicPage(activePage.value))
// 当前焦点下「能跑的东西」：文件标签 / 运行输出标签看 path，临时词库页面看页面 id。
// 输出标签的 path 就是产生这份输出的源文件——焦点在输出窗口时按 F5 要重跑它，
// 而不是让浏览器把整个面板刷新掉。
const activeRunTarget = computed(() => {
  const tab = tabById(activeTabId.value)
  if (tab && (tab.type === 'file' || tab.type === 'output')) return tab.path || ''
  return isTempDicActive.value ? activePage.value : ''
})
const canRunActiveFile = computed(() => {
  const target = activeRunTarget.value
  if (!target) return false
  return isTempDicPage(target) || /\.(n|wn)$/i.test(target)
})
const runHint = computed(() => {
  if (isTempDicActive.value) {
    return '临时词库：F5 / Ctrl+Enter 运行，不写本地文件，刷新不会丢，结果在下方输出面板'
  }
  return canRunActiveFile.value
    ? 'Ctrl+S 保存当前文件，F5 运行，点行号左侧下断点'
    : '仅支持运行 .n / .wn 词库文件'
})

// 页面组件是异步取的，页面窗格渲染前先等模块进内存；paneTick 用来在就绪后触发重渲染
const paneTick = ref(0)

// 自定义页面的内容不写进持久化：html 正文可能有几十 KB，塞进 localStorage 迟早撑爆配额，
// 而且菜单本来每次都要从服务端取。窗口里只留 pageId，渲染时按 id 反查菜单项。
function panePageCacheKey(t) {
  if (isTempDicPage(t.pageId)) return 'temp-dic'
  if (isDocLibPage(t.pageId)) return 'doc-view'
  return t.customUrl || findCustomPage(t.pageId) ? CUSTOM_PAGE_KEY : t.pageId || DEFAULT_PAGE
}

async function loadPanePage(t) {
  await loadPageComponent(panePageCacheKey(t))
  paneTick.value++
}

// ===== 窗格标签：与主标签栏同一套语义（并排、可切换、可关闭） =====
function paneTabsOf(pane, kind) {
  return pane.tabs.filter((t) => t.kind === kind)
}

// 临时词库自带满高编辑器，和其他文件标签一样不要外侧内边距
function paneFillsEditor(pane) {
  const pages = pane.tabs.filter((t) => t.kind === 'page')
  return pages.length === 0 || pages.every((t) => isTempDicPage(t.pageId))
}

function activePaneTab(pane) {
  return pane.tabs.find((t) => paneTabKey(t) === pane.active) || pane.tabs[0] || null
}

function activatePaneTab(pane, t) {
  pane.active = paneTabKey(t)
}

// 标签标题：文件看文件名，页面看菜单标题，运行输出跟顶部那个标签同名
function paneTabTitle(t) {
  if (t.kind === 'file' || t.kind === 'db') return t.path.split('/').pop() || t.path
  if (t.kind === 'output') {
    return t.name || tabById(t.tabId)?.name || '输出'
  }
  return (
    t.name ||
    pageMeta.value[t.pageId]?.title ||
    pageTitleMap.value[t.pageId] ||
    knownPageTitles.value[t.pageId] ||
    '页面'
  )
}

function paneTabIcon(t) {
  if (t.kind === 'file') return Document
  if (t.kind === 'db') return Grid
  if (t.kind === 'output') return Monitor
  return pageIcon(t.pageId) || Document
}

function panePageView(t) {
  // 读取 tick 建立依赖：异步页面模块到货后重新渲染
  void paneTick.value
  return pageCache.get(panePageCacheKey(t)) || LoadPage
}

function panePageProps(t) {
  if (isTempDicPage(t.pageId)) return { tempId: t.pageId }
  if (isDocLibPage(t.pageId)) return { lib: docLibName(t.pageId) }
  const custom = findCustomPage(t.pageId)
  if (custom) return customPageProps(custom)
  // 兼容旧持久化：菜单项已被移除时，退回存下来的 url（至少还能看到外链）
  return t.customUrl ? { url: t.customUrl, html: '', htmlFile: '' } : {}
}

// 关闭整格时的提示标题：取当前显示的那个标签
function paneTitle(pane) {
  const t = activePaneTab(pane)
  return t ? paneTabTitle(t) : '编辑器'
}

// 输出标签：顶部同名标签还开着时共用它的数据，关掉后窗格用自己保存的快照继续显示
function paneOutputTabOf(t) {
  const tab = tabById(t.tabId)
  return tab && tab.type === 'output' ? tab : null
}

// 把来源输出标签的数据抄进所有引用它的窗格标签
function syncPaneOutputTabs(tab) {
  if (!tab || tab.type !== 'output') return
  for (const pane of splitPanes.value) {
    for (const t of pane.tabs) {
      if (t.kind !== 'output' || t.tabId !== tab.id) continue
      t.path = tab.path || ''
      t.name = tab.name || t.name
      t.output = tab.output
      t.segments = Array.isArray(tab.segments) ? tab.segments.slice() : []
      t.problems = Array.isArray(tab.problems) ? tab.problems.map((p) => ({ ...p })) : []
      t.session = tab.session
      t.line = tab.line
      t.outputTab = tab.outputTab || 'output'
    }
  }
}

function paneOutputProps(t) {
  const tab = paneOutputTabOf(t) || t
  return {
    tab: tab.outputTab || 'output',
    path: tab.path,
    output: tab.output || '',
    segments: tab.segments || [],
    problems: tab.problems || [],
    session: tab.session || 'idle',
    line: tab.line || 0,
  }
}

function setPaneOutputTab(t, value) {
  t.outputTab = value
  const tab = paneOutputTabOf(t)
  if (tab) tab.outputTab = value
}

// 主标签 → 窗格标签（保留文件 / 数据库 / 页面 / 输出引用）
function tabToPaneTab(tab) {
  if (!tab) return null
  if (tab.type === 'file' || tab.type === 'db') {
    return {
      kind: tab.type,
      path: tab.path || '',
      pageId: '',
      customUrl: '',
      name: tab.name || '',
      dirty: !!tab.dirty,
      tabId: '',
    }
  }
  if (tab.type === 'page') {
    const custom = findCustomPage(tab.id)
    return {
      kind: 'page',
      path: '',
      pageId: tab.id,
      customUrl: custom ? custom.url : '',
      name: tabTitle(tab.id),
      dirty: false,
      tabId: '',
    }
  }
  return {
    kind: 'output',
    path: tab.path || '',
    pageId: '',
    customUrl: '',
    name: tab.name || '输出',
    dirty: false,
    tabId: tab.id,
    output: tab.output || '',
    segments: Array.isArray(tab.segments) ? tab.segments.slice() : [],
    problems: Array.isArray(tab.problems) ? tab.problems.map((p) => ({ ...p })) : [],
    session: tab.session || 'idle',
    line: tab.line || 0,
    outputTab: tab.outputTab || 'output',
  }
}

async function preparePaneTab(t) {
  if (!t) return
  if (t.kind === 'page') await loadPanePage(t)
  if (t.kind === 'db') preloadDbBrowser()
}

// 向右拆分当前标签：新开一格，里面先放当前标签
async function splitRight() {
  const paneTab = tabToPaneTab(tabById(activeTabId.value))
  if (!paneTab) return
  const pane = {
    id: 'split:' + ++splitSeq,
    tabs: [paneTab],
    active: paneTabKey(paneTab),
    size: 1,
  }
  await preparePaneTab(paneTab)
  splitPanes.value.push(pane)
}

// 从某个窗格再向右拆分：复制它当前显示的那个标签
async function splitPaneRight(pane) {
  const t = activePaneTab(pane)
  if (!t) return
  const copy = { ...t, dirty: false }
  const next = {
    id: 'split:' + ++splitSeq,
    tabs: [copy],
    active: paneTabKey(copy),
    size: 1,
  }
  await preparePaneTab(copy)
  splitPanes.value.push(next)
}

// ===== 标签拖拽：标签栏内左右换位，文件标签还能拖进拆分窗格 =====
// 只写自定义类型：写入 text/plain 会被 Monaco 的默认拖放当成文本插入正在编辑的文件
const EDITOR_TAB_DRAG_TYPE = 'application/x-nebula-editor-tab'
// 拖拽来源：{ kind: 'tab' | 'pane', type?, path?, dirty?, tabId?, paneId? }
const tabDrag = ref(null)
// 当前悬停的编辑组索引（0 = 主编辑组，1.. = 拆分窗格），用于高亮
const dropGroupKey = ref('')

function onTabDragStart(e, tab) {
  tabDrag.value = {
    kind: 'tab',
    type: tab.type,
    tabId: tab.id,
    path: tab.path,
    dirty: !!tab.dirty,
  }
  e.dataTransfer.effectAllowed = 'move'
  try { e.dataTransfer.setData(EDITOR_TAB_DRAG_TYPE, tab.path || tab.id) } catch (err) {}
}

// 窗格里的标签也可以拖到别的编辑组（文件 / 库 / 页面 / 输出都行）
function onPaneTabDragStart(e, pane, t) {
  if (!pane || !t) return
  tabDrag.value = {
    kind: 'pane',
    paneId: pane.id,
    key: paneTabKey(t),
    path: t.path || '',
    dirty: !!t.dirty,
  }
  e.dataTransfer.effectAllowed = 'move'
  try { e.dataTransfer.setData(EDITOR_TAB_DRAG_TYPE, t.path || paneTabKey(t)) } catch (err) {}
}

// 拖动中经过标签：只放行放置，具体位置在 drop 时按鼠标落在标签左/右半边决定
function onTabDragOver(e) {
  if (!tabDrag.value || tabDrag.value.kind !== 'tab') return
  e.preventDefault()
  e.dataTransfer.dropEffect = 'move'
}

// 放到某个标签上：插到它的左半边或右半边，实现左右换位
function onTabDrop(e, tab) {
  const drag = tabDrag.value
  // 不是标签栏内部的拖拽（如底部运行输出拖进来）交给标签栏的 drop 处理
  if (!drag) return
  e.preventDefault()
  e.stopPropagation()
  tabDrag.value = null
  dropGroupKey.value = ''
  // 窗格里的标签拖到主标签栏任意标签上：移回主编辑组
  if (drag.kind === 'pane') {
    const moved = takePaneTab(
      splitPanes.value.find((p) => p.id === drag.paneId),
      drag.key,
    )
    openPaneTabInMain(moved)
    return
  }
  if (drag.kind !== 'tab' || drag.tabId === tab.id) return
  const from = openTabs.value.findIndex((t) => t.id === drag.tabId)
  if (from < 0) return
  const rect = e.currentTarget.getBoundingClientRect()
  const after = e.clientX > rect.left + rect.width / 2
  const [moved] = openTabs.value.splice(from, 1)
  let to = openTabs.value.findIndex((t) => t.id === tab.id)
  if (to < 0) {
    openTabs.value.splice(from, 0, moved)
    return
  }
  if (after) to += 1
  openTabs.value.splice(to, 0, moved)
}

function onTabDragEnd() {
  tabDrag.value = null
  dropGroupKey.value = ''
}

// ===== 运行输出拖到标签栏：开一个独立的输出标签页 =====
// 拖拽数据由 RunOutputPanel 写入，这里只负责接收；
// 放下后面板收起，输出改由标签页常驻显示（与 VSCode 把输出移进编辑器一致）。
const outputDropActive = ref(false)

function hasOutputDrag(e) {
  const types = e.dataTransfer && e.dataTransfer.types
  return !!types && Array.from(types).includes(OUTPUT_TAB_DRAG_TYPE)
}

function onOutputDragOver(e) {
  if (!hasOutputDrag(e)) return
  e.preventDefault()
  e.dataTransfer.dropEffect = 'move'
  outputDropActive.value = true
}

function onOutputDragLeave(e) {
  if (e.currentTarget.contains(e.relatedTarget)) return
  outputDropActive.value = false
}

function onOutputDrop(e) {
  if (!hasOutputDrag(e)) return
  e.preventDefault()
  e.stopPropagation()
  outputDropActive.value = false
  let payload = null
  try {
    payload = JSON.parse(e.dataTransfer.getData(OUTPUT_TAB_DRAG_TYPE))
  } catch (err) {
    return
  }
  if (!payload) return
  openOutputTab(payload)
  closePanel()
}

// 同一来源文件只留一个输出标签，重复拖拽时用最新快照覆盖
function openOutputTab(payload) {
  const path = String(payload.path || '')
  const id = 'output:' + path
  let tab = tabById(id)
  if (!tab) {
    tab = {
      id,
      type: 'output',
      path,
      name: '',
      output: '',
      segments: [],
      problems: [],
      session: 'idle',
      line: 0,
      outputTab: 'output',
    }
    openTabs.value.push(tab)
  }
  tab.output = String(payload.output || '')
  tab.segments = Array.isArray(payload.segments) ? payload.segments : []
  tab.problems = Array.isArray(payload.problems) ? payload.problems.map((p) => ({ ...p })) : []
  tab.session = String(payload.session || 'idle')
  tab.line = Number(payload.line) || 0
  tab.outputTab = ['problems', 'preview'].includes(payload.tab) ? payload.tab : 'output'
  tab.name = tempDicTitleByRunPath(path)
    ? '输出 · ' + tempDicTitleByRunPath(path)
    : '输出 · ' + (path.split('/').pop() || '运行结果')
  syncPaneOutputTabs(tab)
  activateTab(id)
}

// 标签页开着时继续调试 / 再次运行，输出跟着更新（只更新同来源文件的标签）
watch(
  () => [ideDebug.path, ideDebug.output, ideDebug.segments, ideDebug.problems, ideDebug.session, ideDebug.line],
  () => {
    for (const tab of openTabs.value) {
      if (tab.type !== 'output' || !tab.path || tab.path !== ideDebug.path) continue
      tab.output = ideDebug.output
      // 分段（图片 / GIF）也要一起换，否则标签页一直停在拖进来那一刻的画面
      tab.segments = Array.isArray(ideDebug.segments) ? ideDebug.segments.slice() : []
      tab.problems = ideDebug.problems.slice()
      tab.session = ideDebug.session
      tab.line = ideDebug.line
      syncPaneOutputTabs(tab)
    }
    for (const pane of splitPanes.value) {
      for (const t of pane.tabs) {
        if (t.kind !== 'output' || !t.path || t.path !== ideDebug.path) continue
        t.output = ideDebug.output
        t.segments = Array.isArray(ideDebug.segments) ? ideDebug.segments.slice() : []
        t.problems = ideDebug.problems.slice()
        t.session = ideDebug.session
        t.line = ideDebug.line
      }
    }
  },
  { deep: true },
)

function onGroupDragOver(e, index) {
  const drag = tabDrag.value
  if (!drag) return
  const target = index === 0 ? null : splitPanes.value[index - 1]
  if (index > 0 && !target) return
  // 来源组自身不需要响应
  const isSource = index === 0
    ? drag.kind === 'tab'
    : drag.kind === 'pane' && drag.paneId === target.id
  if (isSource) return
  e.preventDefault()
  e.dataTransfer.dropEffect = 'move'
  dropGroupKey.value = String(index)
}

function onGroupDragLeave(e, index) {
  if (e.currentTarget.contains(e.relatedTarget)) return
  if (dropGroupKey.value === String(index)) dropGroupKey.value = ''
}

async function onGroupDrop(e, index) {
  e.preventDefault()
  const drag = tabDrag.value
  tabDrag.value = null
  dropGroupKey.value = ''
  if (!drag) return
  const target = index === 0 ? null : splitPanes.value[index - 1]
  if (index > 0 && !target) return
  const isSource = index === 0
    ? drag.kind === 'tab'
    : drag.kind === 'pane' && drag.paneId === target.id
  if (isSource) return
  if (drag.dirty) {
    ElMessage.warning('该文件有未保存的修改，请先保存后再拖拽移动')
    return
  }

  if (index === 0) {
    // 窗格标签 → 主编辑组：从窗格里摘出来，回到顶部标签栏
    const moved = takePaneTab(
      splitPanes.value.find((p) => p.id === drag.paneId),
      drag.key,
    )
    openPaneTabInMain(moved)
    return
  }

  if (drag.kind === 'tab') {
    // 主标签 → 窗格：加进目标窗格的标签栏，和主标签栏一样多个标签并排，
    // 既不替换原来的标签，也不再另开一格
    const paneTab = tabToPaneTab(tabById(drag.tabId))
    if (!paneTab) return
    detachFileTab(drag.tabId)
    addPaneTab(target, paneTab)
    return
  }

  // 窗格标签 → 另一个窗格：从源窗格摘出来，放进目标窗格的标签栏
  const moved = takePaneTab(
    splitPanes.value.find((p) => p.id === drag.paneId),
    drag.key,
  )
  addPaneTab(target, moved)
}

// 从窗格里取下一个标签；窗格空了就整格移除，取走的是当前标签时顺位激活邻居
function takePaneTab(pane, key) {
  if (!pane || !key) return null
  const idx = pane.tabs.findIndex((t) => paneTabKey(t) === key)
  if (idx < 0) return null
  const [moved] = pane.tabs.splice(idx, 1)
  if (!pane.tabs.length) {
    splitPanes.value = splitPanes.value.filter((p) => p.id !== pane.id)
    return moved
  }
  if (pane.active === key) {
    pane.active = paneTabKey(pane.tabs[Math.min(idx, pane.tabs.length - 1)])
  }
  return moved
}

// 把标签放进窗格的标签栏末尾并激活（已存在同一个文件则只激活）
function addPaneTab(pane, t) {
  if (!pane || !t) return
  const key = paneTabKey(t)
  const existed = pane.tabs.find((x) => paneTabKey(x) === key)
  if (existed) {
    pane.active = key
    return
  }
  pane.tabs.push(t)
  pane.active = key
  void preparePaneTab(t)
}

// 窗格标签回到主标签栏
function openPaneTabInMain(t) {
  if (!t) return
  if (t.kind === 'file') openFile(t.path)
  else if (t.kind === 'db') openDbBrowser(t.path)
  else if (t.kind === 'page') openPage(t.pageId)
}

// 把文件标签从顶部标签栏移出（拖入拆分窗格），不做关闭确认
function detachFileTab(tabId) {
  const idx = openTabs.value.findIndex((t) => t.id === tabId)
  if (idx < 0) return
  const [tab] = openTabs.value.splice(idx, 1)
  if (activeTabId.value !== tab.id) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

// 拖动分隔条调整相邻两组宽度：只改这两组的权重，其他组不受影响
let resizeState = null

function groupSize(index) {
  return index === 0 ? mainSize.value : splitPanes.value[index - 1].size
}

function setGroupSize(index, size) {
  if (index === 0) mainSize.value = size
  else splitPanes.value[index - 1].size = size
}

function startResize(e, index) {
  if (e.button !== 0) return
  const container = e.currentTarget.parentElement
  const groups = container ? [...container.querySelectorAll(':scope > .vsc-editor-group')] : []
  const left = groups[index]
  const right = groups[index + 1]
  if (!left || !right) return
  resizeState = {
    index,
    startX: e.clientX,
    leftWidth: left.getBoundingClientRect().width,
    rightWidth: right.getBoundingClientRect().width,
    leftSize: groupSize(index),
    rightSize: groupSize(index + 1),
  }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onResizeMove)
  document.addEventListener('mouseup', stopResize)
  e.preventDefault()
}

function onResizeMove(e) {
  const s = resizeState
  if (!s) return
  const total = s.leftWidth + s.rightWidth
  const min = 220
  const left = Math.min(total - min, Math.max(min, s.leftWidth + (e.clientX - s.startX)))
  const ratio = (s.leftSize + s.rightSize) / total
  setGroupSize(s.index, left * ratio)
  setGroupSize(s.index + 1, (total - left) * ratio)
}

function stopResize() {
  resizeState = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onResizeMove)
  document.removeEventListener('mouseup', stopResize)
}

// 关闭窗格里的一个标签；关掉最后一个时整格消失
async function closePaneTab(pane, t) {
  if (!pane || !t) return
  if (t.dirty) {
    try {
      await ElMessageBox.confirm(
        `「${paneTabTitle(t)}」有未保存的修改，仍然关闭吗？`,
        '关闭标签页',
        { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  takePaneTab(pane, paneTabKey(t))
  if (t.kind === 'file') clearUnusedFileDraft(t.path)
}

// 关闭整格（连带里面所有标签）
async function closeSplitPane(id) {
  const idx = splitPanes.value.findIndex((p) => p.id === id)
  if (idx < 0) return
  const pane = splitPanes.value[idx]
  const dirty = pane.tabs.filter((t) => t.dirty).map((t) => paneTabTitle(t))
  if (dirty.length) {
    try {
      await ElMessageBox.confirm(
        `「${dirty.join('、')}」有未保存的修改，仍然关闭吗？`,
        '关闭拆分',
        { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  const filePaths = pane.tabs.filter((t) => t.kind === 'file').map((t) => t.path)
  splitPanes.value.splice(idx, 1)
  for (const p of filePaths) clearUnusedFileDraft(p)
}

// 关闭引用被删除路径的标签（与关闭标签无关，拆分编辑器各自独立）
function closeSplitPanesOf(path) {
  removePaneTabs(
    (t) =>
      (t.kind === 'file' || t.kind === 'db') &&
      (t.path === path || t.path.startsWith(path + '/')),
  )
}

// 从所有窗格里摘掉符合条件的标签，空窗格一并收掉
function removePaneTabs(predicate) {
  splitPanes.value = splitPanes.value
    .map((p) => {
      const tabs = p.tabs.filter((t) => !predicate(t))
      if (tabs.length === p.tabs.length) return p
      if (!tabs.length) return null
      const keys = tabs.map(paneTabKey)
      return { ...p, tabs, active: keys.includes(p.active) ? p.active : keys[0] }
    })
    .filter(Boolean)
}

// 关闭标签：活动标签关闭后优先激活右侧，其次左侧，最后回到默认页
async function closeTab(id) {
  const idx = openTabs.value.findIndex((t) => t.id === id)
  if (idx < 0) return
  const tab = openTabs.value[idx]
  if (tab.dirty) {
    try {
      await ElMessageBox.confirm(
        `「${tab.name}」有未保存的修改，仍然关闭吗？`,
        '关闭标签页',
        { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  // 关掉顶部输出标签前先把内容存进窗格快照，拆分窗格继续显示
  if (tab.type === 'output') syncPaneOutputTabs(tab)
  openTabs.value.splice(idx, 1)
  if (tab.type === 'file') clearUnusedFileDraft(tab.path)
  if (activeTabId.value !== id) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

// ===== 标签栏右键菜单：关闭 / 关闭其他 / 移动编辑器 / 全部关闭 =====
// 与资源管理器用的是两套菜单状态（条目不同），打开时互相关闭，避免叠在一起。
const tabCtx = ref(null)
const TAB_CTX_MENU_WIDTH = 160
const TAB_CTX_MENU_HEIGHT = 220

function openTabCtxMenu(e, tab, source = 'main') {
  closeCtxMenu()
  closeNavCtxMenu()
  const x = Math.max(8, Math.min(e.clientX, window.innerWidth - TAB_CTX_MENU_WIDTH - 8))
  const y = Math.max(8, Math.min(e.clientY, window.innerHeight - TAB_CTX_MENU_HEIGHT - 8))
  tabCtx.value = {
    source,
    id: tab?.id || '',
    paneId: tab?.paneId || '',
    key: tab?.key || '',
    x,
    y,
  }
  document.addEventListener('click', closeTabCtxMenu)
  document.addEventListener('keydown', onTabCtxKeydown)
  window.addEventListener('scroll', closeTabCtxMenu, true)
}

function closeTabCtxMenu() {
  tabCtx.value = null
  document.removeEventListener('click', closeTabCtxMenu)
  document.removeEventListener('keydown', onTabCtxKeydown)
  window.removeEventListener('scroll', closeTabCtxMenu, true)
}

function onTabCtxKeydown(e) {
  if (e.key === 'Escape') closeTabCtxMenu()
}

// 标签上右键：带「关闭 / 关闭其他」；标签栏空白处或拆分编辑器的标签上右键：只有「全部关闭」
function onTabContextMenu(e, tab) {
  openTabCtxMenu(e, tab)
}

function onTabsBarContextMenu(e) {
  openTabCtxMenu(e, null)
}

// 窗格里的标签右键：能单独关闭 / 移动这一格里的某个标签
function onPaneTabCtxMenu(e, pane, t) {
  openTabCtxMenu(e, { paneId: pane.id, key: paneTabKey(t) }, 'pane')
}

// 批量关闭前只弹一次确认：逐个标签弹窗在「全部关闭」场景下会很吵
async function confirmDiscardDirty(names, title) {
  if (!names.length) return true
  try {
    await ElMessageBox.confirm(
      `「${names.join('、')}」有未保存的修改，关闭后修改将会丢失，确定关闭吗？`,
      title,
      { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
    )
    return true
  } catch (e) {
    return false
  }
}

function dirtyFileNames(tabs) {
  return tabs.filter((t) => t.type !== 'page' && t.dirty).map((t) => t.name)
}

// 关闭其他标签：保留右键选中的那个，不动拆分编辑器
async function closeOtherTabs(keepId) {
  const keep = tabById(keepId)
  if (!keep) return
  const closing = openTabs.value.filter((t) => t.id !== keepId)
  if (!(await confirmDiscardDirty(dirtyFileNames(closing), '关闭其他标签页'))) return
  openTabs.value = [keep]
  for (const t of closing) {
    if (t.type === 'file') clearUnusedFileDraft(t.path)
  }
  activateTab(keepId)
}

// 全部关闭：顶部标签 + 拆分编辑器一起清空（否则只关标签，拆分编辑器还留在屏幕上，
// 看起来像没生效），最后回到默认页，保证工作区不是空的
async function closeAllTabs() {
  const dirty = [
    ...dirtyFileNames(openTabs.value),
    ...splitPanes.value.flatMap((p) =>
      p.tabs.filter((t) => t.dirty).map((t) => paneTabTitle(t)),
    ),
  ]
  if (!(await confirmDiscardDirty(dirty, '全部关闭'))) return
  const filePaths = [
    ...openTabs.value.filter((t) => t.type === 'file').map((t) => t.path),
    ...splitPanes.value.flatMap((p) =>
      p.tabs.filter((t) => t.kind === 'file').map((t) => t.path),
    ),
  ]
  openTabs.value = []
  splitPanes.value = []
  activeTabId.value = ''
  for (const p of filePaths) clearUnusedFileDraft(p)
  openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

function runTabCtxCommand(cmd) {
  const menu = tabCtx.value
  closeTabCtxMenu()
  if (!menu) return
  if (cmd === 'close') {
    if (menu.source === 'pane') {
      const pane = splitPanes.value.find((p) => p.id === menu.paneId)
      const t = pane?.tabs.find((x) => paneTabKey(x) === menu.key)
      if (pane && t) closePaneTab(pane, t)
    } else if (menu.id) {
      closeTab(menu.id)
    }
  } else if (cmd === 'others') {
    if (menu.id) closeOtherTabs(menu.id)
  } else if (cmd === 'move-right') {
    if (menu.source === 'pane') movePaneTabToNewGroup(menu.paneId, menu.key)
    else if (menu.id) moveMainTabToSplit(menu.id)
  } else if (cmd === 'move-main') {
    if (menu.source === 'pane') movePaneTabToMain(menu.paneId, menu.key)
  } else if (cmd === 'all') {
    closeAllTabs()
  }
}

// 主标签 → 最右侧的编辑器组；还没有拆分就新开一格
async function moveMainTabToSplit(tabId) {
  const paneTab = tabToPaneTab(tabById(tabId))
  if (!paneTab) return
  if (paneTab.dirty) {
    ElMessage.warning('该文件有未保存的修改，请先保存后再移动')
    return
  }
  detachFileTab(tabId)
  const last = splitPanes.value[splitPanes.value.length - 1]
  if (last) {
    addPaneTab(last, paneTab)
    return
  }
  const pane = {
    id: 'split:' + ++splitSeq,
    tabs: [paneTab],
    active: paneTabKey(paneTab),
    size: 1,
  }
  splitPanes.value.push(pane)
  await preparePaneTab(paneTab)
}

// 窗格标签 → 主编辑器组
function movePaneTabToMain(paneId, key) {
  const moved = takePaneTab(
    splitPanes.value.find((p) => p.id === paneId),
    key,
  )
  openPaneTabInMain(moved)
}

// 窗格标签 → 新开一格（页面 / 文件都能搬过去）
async function movePaneTabToNewGroup(paneId, key) {
  const pane = splitPanes.value.find((p) => p.id === paneId)
  const t = pane?.tabs.find((x) => paneTabKey(x) === key)
  if (!t) return
  if (t.dirty) {
    ElMessage.warning('该文件有未保存的修改，请先保存后再移动')
    return
  }
  const copy = { ...t, dirty: false }
  const next = {
    id: 'split:' + ++splitSeq,
    tabs: [copy],
    active: paneTabKey(copy),
    size: 1,
  }
  splitPanes.value.push(next)
  await preparePaneTab(copy)
}

function entryIcon(entry) {
  if (entry.type === 'files' || entry.type === 'run') return entry.icon
  return entry.type === 'group' ? entry.group.icon : entry.item.icon
}

function entryTitle(entry) {
  if (entry.type === 'files' || entry.type === 'run') return entry.title
  return entry.type === 'group' ? entry.group.title : entry.item.title
}

// 活动栏高亮：资源管理器 / 运行和调试 / 分组对应侧栏内容，单页对应当前标签；
// 侧栏收起时当前标签若是单页条目（如「插件」），高亮让给该单页，避免指示条还停在原侧栏图标上
function isEntryActive(entry) {
  if (entry.type === 'item') {
    return sidebarCollapsed.value && activeTabId.value === entry.item.id
  }
  if (sidebarCollapsed.value) {
    const activeItem = activityEntries.value.find((e) => e.type === 'item' && e.item.id === activeTabId.value)
    if (activeItem) return false
  }
  if (entry.type === 'files') return activeSection.value.type === 'files'
  if (entry.type === 'run') return activeSection.value.type === 'run'
  return activeSection.value.type === 'group' && activeSection.value.id === entry.group.id
}

// 活动栏：资源管理器 / 运行和调试 / 分组再次点击收起侧栏；单页直接打开标签并收起侧栏
function onActivityClick(entry) {
  if (entry.type === 'item') {
    openPage(entry.item.id)
    // 单页没有自己的二级菜单，点它时收起仍在展示别的分组的侧栏
    sidebarCollapsed.value = true
    return
  }
  const kind = entry.type
  const id = entry.type === 'group' ? entry.group.id : kind
  // 资源管理器 / 运行和调试的 activeSection 不记录 id，只按类型判断是否重复点击
  const same = activeSection.value.type === kind && (kind !== 'group' || activeSection.value.id === id)
  if (same) {
    sidebarCollapsed.value = !sidebarCollapsed.value
    return
  }
  activeSection.value = kind === 'group' ? { type: 'group', id } : { type: kind }
  sidebarCollapsed.value = false
  if (kind === 'files' && !fileExplorer.tree.length && !fileExplorer.loading) {
    loadFileExplorer()
  }
}

// 二级侧栏里的插件项：插件已经打开（活动标签就是它）时再点一次页面不会变化，
// 直接收起二级侧栏给出反馈，避免看起来像点击没反应。
function onSidebarItemClick(item) {
  if (activeTabId.value === item.id) {
    sidebarCollapsed.value = true
    return
  }
  openPage(item.id)
}

function openMobileNav() {
  mobileMenuOpen.value = true
}
provide('openMobileNav', openMobileNav)

function onMobileMenuSelect(page) {
  mobileMenuOpen.value = false
  switchPage(page)
}

// Element Plus 没有机器人图标：四个 IM 适配器（QQ官方 / 云湖 / 飞书 / Secluded）共用这一个。
// 走内联 SVG + currentColor，侧栏 hover / 选中态的换色能直接继承，不用额外写主题分支。
const RobotIcon = () =>
  h(
    'svg',
    {
      xmlns: 'http://www.w3.org/2000/svg',
      viewBox: '0 0 24 24',
      fill: 'none',
      stroke: 'currentColor',
      'stroke-width': 1.8,
      'stroke-linecap': 'round',
      'stroke-linejoin': 'round',
    },
    [
      h('path', { d: 'M12 8V4H8' }),
      h('rect', { x: 4, y: 8, width: 16, height: 12, rx: 2.5 }),
      h('path', { d: 'M2 14h2' }),
      h('path', { d: 'M20 14h2' }),
      h('path', { d: 'M15 13v2' }),
      h('path', { d: 'M9 13v2' }),
    ],
  )

const ICONS = {
  Odometer,
  Monitor,
  Cloudy,
  Setting,
  Connection,
  ChatDotRound,
  FolderOpened,
  Document,
  Box,
  Delete,
  Grid,
  Files,
  VideoPlay,
  Cpu,
  Timer,
  Promotion,
  Picture,
  Wallet,
  Money,
  Coin,
  CreditCard,
  Ticket,
  Goods,
  ShoppingCart,
  TrendCharts,
  DataAnalysis,
  PieChart,
  Histogram,
  VideoCamera,
  VideoCameraFilled,
  Film,
  Camera,
  Headset,
  Mic,
  Star,
  StarFilled,
  Notebook,
  Memo,
  Calendar,
  Clock,
  Bell,
  Lock,
  Key,
  User,
  UserFilled,
  Tools,
  House,
  Shop,
  Search,
  Edit,
  Link,
  Share,
  Download,
  Upload,
  InfoFilled,
  Warning,
  CircleCheck,
  QuestionFilled,
  Folder,
  Refresh,
  Robot: RobotIcon,
}
function iconOf(name) {
  return (name && ICONS[name]) || null
}

const pluginMenus = ref({ groups: [], items: [] })
// 菜单项历史标题：关闭插件后其菜单项会从列表消失，已打开的标签页仍用最后已知标题，避免回退成内部 id
const knownPageTitles = ref({})

async function loadPluginMenus() {
  try {
    const data = await apiPost({ type: 'list_plugins' })
    const groups = Array.isArray(data?.groups) ? data.groups : []
    const items = Array.isArray(data?.items) ? data.items : []
    pluginMenus.value = { groups, items }
    const titles = { ...knownPageTitles.value }
    for (const it of items) {
      if (it && it.id && it.title) titles[it.id] = it.title
    }
    knownPageTitles.value = titles
    // 自定义页面（url / html / htmlFile）的内容来自菜单项本身，菜单变了窗格里要重新取一次组件
    for (const pane of splitPanes.value) {
      for (const t of pane.tabs) {
        if (t.kind === 'page') loadPanePage(t)
      }
    }
    // 主编辑区正停在自定义页面上时同样要重取，否则注入的 HTML 改了也看不到
    const active = tabById(activeTabId.value)
    if (active && active.type === 'page') applyPage(active.id)
  } catch (e) {
    console.error('加载插件菜单失败:', e)
    ElMessage.error({
      message: `加载菜单失败：${e?.message || e}`,
      duration: 8000,
      showClose: true,
    })
    // 只打 console 的话，页面就是一片“没有可显示的页面”，完全看不出是接口挂了。
    pluginMenus.value = { groups: [], items: [] }
  }
}

// 一级侧边栏条目：菜单项带 parent 时按 parent 名聚成独立的一级分组（如「对接机器人」），
// 点击活动栏图标展开二级侧边栏；分组图标取组内首项图标、排序取组内最小值。
// 未登记到 groups 的自定义 group 名同样生成一级分组，方便库通过 menu.json 自定义一级图标。
const navEntries = computed(() => {
  const groups = pluginMenus.value.groups || []
  // AI 协作改为 SOLO 模式的左侧常驻面板，不再作为菜单/标签页入口
  const items = (pluginMenus.value.items || []).filter((it) => it.id !== 'ai-chat')
  const groupMap = new Map()
  for (const g of groups) {
    groupMap.set(g.id, { id: g.id, title: g.title, icon: g.icon || '', order: g.order ?? 0, items: [], custom: false })
  }
  const parentMap = new Map()
  for (const it of items) {
    const order = it.order ?? 0
    const parent = String(it.parent || '').trim()
    if (parent) {
      let pg = parentMap.get(parent)
      if (!pg) {
        pg = { id: `p:${parent}`, title: parent, icon: it.icon || '', order, items: [] }
        parentMap.set(parent, pg)
      } else if (order < pg.order) {
        pg.order = order
        if (it.icon) pg.icon = it.icon
      }
      pg.items.push(it)
      continue
    }
    if (!it.group) continue
    let g = groupMap.get(it.group)
    if (!g) {
      g = { id: it.group, title: it.group, icon: it.icon || '', order, items: [], custom: true }
      groupMap.set(it.group, g)
    } else if (g.custom && order < g.order) {
      g.order = order
      if (it.icon) g.icon = it.icon
    }
    g.items.push(it)
  }
  const entries = []
  for (const g of [...groupMap.values(), ...parentMap.values()]) {
    if (!g.items.length) continue
    entries.push({
      type: 'group',
      key: `g:${g.id}`,
      order: g.order,
      group: { id: g.id, title: g.title, icon: g.icon, order: g.order },
      children: g.items.slice().sort((a, b) => (a.order ?? 0) - (b.order ?? 0)),
    })
  }
  for (const it of items) {
    if (!it.group && !String(it.parent || '').trim()) {
      entries.push({ type: 'item', key: `i:${it.id}`, order: it.order ?? 0, item: it })
    }
  }
  return entries.sort((a, b) => a.order - b.order)
})

// 活动栏左侧激活条：用一条独立指示条跟随当前按钮滑动，
// 而不是每个按钮各自显隐 ::before（那样切换是硬跳的）。
const activityListRef = ref(null)
const activityIndicator = ref({ ready: false, visible: false, top: 0, height: 48 })
const activeActivityKey = computed(() => {
  const entry = activityEntries.value.find((e) => isEntryActive(e))
  return entry ? entry.key : ''
})

function updateActivityIndicator() {
  const list = activityListRef.value
  if (!list) return
  const key = activeActivityKey.value
  const btn = key
    ? Array.from(list.querySelectorAll('.vsc-activity-btn[data-activity-key]')).find(
        (el) => el.dataset.activityKey === key,
      )
    : null
  if (!btn) {
    activityIndicator.value.visible = false
    activityIndicator.value.ready = true
    return
  }
  activityIndicator.value = {
    ready: true,
    visible: true,
    top: btn.offsetTop,
    height: btn.offsetHeight,
  }
}

watch(
  [activeActivityKey, isMobile],
  () => nextTick(updateActivityIndicator),
  { flush: 'post' },
)
onMounted(() => nextTick(updateActivityIndicator))

const pageGroupMap = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) {
    const parent = String(it.parent || '').trim()
    if (parent) m[it.id] = `p:${parent}`
    else if (it.group) m[it.id] = it.group
  }
  return m
})

// F5：与 VSCode 一致——暂停时继续，空闲时运行当前文件。
// 编辑器内由 Monaco 的 F5 动作处理，这里兜底输出面板 / 资源管理器等焦点；
// 运行输出标签也算可运行焦点（F5 重跑它对应的源文件），
// 只有当前标签根本不可运行（设置、文档等页面）时才把 F5 留给浏览器刷新。
function onGlobalF5(e) {
  if (e.key !== 'F5' || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return
  if (!canRunActiveFile.value) return
  const target = e.target
  if (target && target.closest && target.closest('.monaco-editor')) return
  e.preventDefault()
  f5Shortcut()
}

// 窗口缩小时同步收窄 AI 停靠栏，保持编辑区可见
function onGlobalResize() {
  if (workspaceMode.value === 'solo') aiDockWidth.value = clampAiDockWidth(aiDockWidth.value)
}

onMounted(() => {
  loadBg()
  window.addEventListener('keydown', onGlobalF5)
  window.addEventListener('resize', onGlobalResize)
})

onUnmounted(() => {
  revokeBgBlob()
  window.removeEventListener('keydown', onGlobalF5)
  window.removeEventListener('resize', onGlobalResize)
})

import LoadPage from '@/views/Load.vue'
import DocViewer from '@/views/DocViewer.vue'
// 页面按需加载，但**不用** defineAsyncComponent：
// 公网隧道下页面 chunk 要 2~3 秒才回来，这期间菜单等数据一到就会触发重渲染，
// 等异步组件回填时锚点已经失效，Vue 会抛 nextSibling of null，整棵树被打断（表现为白屏）。
// 这里改成「先把模块取回来，再设置 currentView」，渲染阶段永远是普通同步组件。
const pageLoaders = {
  'sys-status': () => import('@/views/SysStatus.vue'),
  'rt-terminal': () => import('@/views/LogView.vue'),
  'rt-security': () => import('@/views/SecurityCheck.vue'),
  'basic-server': () => import('@/views/basic/Server.vue'),
  'basic-server-list': () => import('@/views/basic/ServerList.vue'),
  'basic-ftp': () => import('@/views/basic/Ftp.vue'),
  'basic-sftp': () => import('@/views/basic/Sftp.vue'),
  'adapter-napcat': () => import('@/views/adapter/NapCat.vue'),
  'bot-sandbox': () => import('@/views/adapter/BotSandbox.vue'),
  'temp-dic': () => import('@/views/TempDicEditor.vue'),
  'ai-chat': () => import('@/views/AIChat.vue'),
  'opui-panel': () => import('@/views/OpuiPanel.vue'),
  'file-manager': () => import('@/views/FileManager.vue'),
  'package-manager': () => import('@/views/PackageManager.vue'),
  'doc-view': () => Promise.resolve({ default: DocViewer }),
  'settings': () => import('@/views/Settings.vue'),
  // 词库注入的动态页面（带 url）
  __custom: () => import('@/views/CustomPage.vue'),
}

const DEFAULT_PAGE = 'sys-status'
const DEFAULT_LOAD_PAGE = 'load-page'
const CUSTOM_PAGE_KEY = '__custom'

// 单库文档标签页：id 形如 doc-lib:<库名>，复用文档视图并按库过滤。
// 库管理卡片上的「查看文档」用 navigate('doc-lib:<库名>') 打开，一个库一个标签。
const DOC_LIB_PREFIX = 'doc-lib:'
const isDocLibPage = (id) => typeof id === 'string' && id.startsWith(DOC_LIB_PREFIX)
const docLibName = (id) => id.slice(DOC_LIB_PREFIX.length)
const docLibTitle = (id) => '文档 · ' + docLibName(id)

const pageCache = new Map()

async function loadPageComponent(page) {
  if (pageCache.has(page)) return pageCache.get(page)
  const loader = pageLoaders[page]
  if (!loader) return null
  const mod = await loader()
  const comp = mod?.default || null
  if (comp) pageCache.set(page, comp)
  return comp
}

const activePage = ref(DEFAULT_LOAD_PAGE)
const currentView = shallowRef(LoadPage)
const currentViewProps = shallowRef({})
// 文件标签用的组件也提前解析好，避免打开文件时再走一次异步占位。
const FileManagerView = shallowRef(null)

// 预热文件编辑器：等首屏稳定后再拉，避免和当前页面抢本来就不宽的隧道带宽。
function preloadFileManager() {
  loadPageComponent('file-manager').then((comp) => {
    if (comp) FileManagerView.value = comp
  })
}
if (typeof requestIdleCallback === 'function') {
  requestIdleCallback(preloadFileManager, { timeout: 5000 })
  requestIdleCallback(preloadDbBrowser, { timeout: 8000 })
} else {
  setTimeout(preloadFileManager, 2500)
  setTimeout(preloadDbBrowser, 4000)
}

// ================= URL 工具 =================
function getPageFromUrl() {
  return new URLSearchParams(location.search).get('page')
}

function updateUrl(page) {
  const url = new URL(location.href)
  url.searchParams.set('page', page)
  history.replaceState(null, '', url)
}

// 切到文件标签时清掉 URL 里的 page 参数，刷新后能回到该文件
function clearPageFromUrl() {
  const url = new URL(location.href)
  if (!url.searchParams.has('page')) return
  url.searchParams.delete('page')
  history.replaceState(null, '', url)
}

// 动态页面：词库经注入类 面板 添加的菜单项。
// 三种内容来源：内联 html / htmlFile（本地 HTML 文件）/ url（外链 iframe），
// 只要带其中任一字段就算「自定义页面」，与内置页面走不同的渲染路径。
function findCustomPage(page) {
  const item = (pluginMenus.value.items || []).find((it) => it.id === page)
  if (!item) return null
  return item.url || item.html || item.htmlFile ? item : null
}

function customPageProps(item) {
  if (!item) return {}
  return { url: item.url || '', html: item.html || '', htmlFile: item.htmlFile || '' }
}

// 自定义页面自带完整布局（iframe 铺满）：走 flush，让页面直接撑满编辑区
const activePageIsCustom = computed(() => !!findCustomPage(activePage.value))


let applyPageSeq = 0

// 注意这里是 async：先确保页面模块已经在内存里，再设置 currentView。
// 快速连点标签时用序号丢弃过期结果，避免把 A 页面渲染到 B 标签上。
async function applyPage(page) {
  // 旧链接里的 temp-dic 新建一份；刷新后只剩 id 的临时词库按原编号补回内存文档
  if (page === 'temp-dic') page = createTempDic()
  else if (isTempDicPage(page)) ensureTempDic(page)
  const docLib = isDocLibPage(page)
  const custom = findCustomPage(page)
  const tempDic = isTempDicPage(page)
  let target = page
  if (docLib) target = 'doc-view'
  else if (!pageLoaders[page] && !custom && !tempDic) {
    target = isMobile.value ? 'file-manager' : DEFAULT_PAGE
  }
  const seq = ++applyPageSeq
  activePage.value = target
  updateUrl(docLib ? page : target)

  const cacheKey = docLib
    ? 'doc-view'
    : custom && target === page
      ? CUSTOM_PAGE_KEY
      : tempDic
        ? 'temp-dic'
        : target
  if (!pageCache.has(cacheKey)) {
    // 没缓存就先显示加载页，避免出现「空编辑器」再突然跳变。
    currentView.value = LoadPage
    currentViewProps.value = {}
  }

  const comp = await loadPageComponent(cacheKey)
  if (seq !== applyPageSeq) return
  currentViewProps.value = docLib
    ? { lib: docLibName(page) }
    : custom && target === page
      ? customPageProps(custom)
      : tempDic
        ? { tempId: target }
        : {}
  currentView.value = comp || LoadPage
}

// 打开 / 切换功能页标签（不改变左侧栏内容）
function openPage(page) {
  // 旧链接里的 temp-dic 新建一份；刷新后只剩 id 的临时词库按原编号补回内存文档
  if (page === 'temp-dic') page = createTempDic()
  else if (isTempDicPage(page)) ensureTempDic(page)
  // 手机端不提供 AI 协作入口
  if (page === 'ai-chat' && isMobile.value) {
    return
  }
  const tempDic = isTempDicPage(page)
  const docLib = isDocLibPage(page)
  if (!pageLoaders[page] && !findCustomPage(page) && !tempDic && !docLib) {
    return
  }
  // 文件编辑页只给手机端浏览文件用；桌面端文件都走顶部文件标签
  if (page === 'file-manager' && !isMobile.value) {
    return
  }
  if (!tabById(page)) {
    openTabs.value.push({
      id: page,
      type: 'page',
      name: docLib ? docLibTitle(page) : tempDic ? tempDicTitle(page) : '',
    })
  }
  activateTab(page)
}

// 导航（移动端菜单等）：打开标签并同步侧栏分组
function switchPage(page) {
  if (!pageLoaders[page] && !findCustomPage(page)) {
    return
  }
  openPage(page)
  const g = pageGroupMap.value[page]
  activeSection.value = g ? { type: 'group', id: g } : { type: 'item', id: page }
}

provide('navigate', openPage)
provide('openFile', openFile)

// ===== 工作区状态：跟随标签 / 拆分 / 模式变化写入 localStorage =====
// 还开着的临时词库：顶部标签、拆分窗格、当前页与 URL 都算，关闭后不再留源码
function liveTempDicIds() {
  const ids = []
  for (const t of openTabs.value) {
    if (t.type === 'page' && isTempDicPage(t.id)) ids.push(t.id)
  }
  for (const p of splitPanes.value) {
    for (const t of p.tabs) {
      if (t.kind === 'page' && isTempDicPage(t.pageId)) ids.push(t.pageId)
    }
  }
  const urlPage = getPageFromUrl()
  if (isTempDicPage(urlPage)) ids.push(urlPage)
  if (isTempDicPage(activePage.value)) ids.push(activePage.value)
  return ids
}

function saveWorkspaceState() {
  try {
    retainTempDic(liveTempDicIds())
    const activeTab = tabById(activeTabId.value)
    if (fileExplorer.tree.length) lastExpandedDirs = [...collectExpanded(fileExplorer.tree)]
    localStorage.setItem(
      WORKSPACE_STORAGE_KEY,
      JSON.stringify({
        workspaceMode: workspaceMode.value,
        fileTabs: openTabs.value
          .filter((t) => t.type === 'file' || t.type === 'db')
          .map((t) => t.path),
        activeFile: activeTab && (activeTab.type === 'file' || activeTab.type === 'db') ? activeTab.path : '',
        // 临时词库（.n / .wn）只存页面 id：源码在 tempDic.js 里单独落盘，刷新后原样恢复
        tempTabs: openTabs.value
          .filter((t) => t.type === 'page' && isTempDicPage(t.id))
          .map((t) => t.id),
        // 窗格按标签组保存；运行输出标签不持久化（输出内容本来就是临时的）
        splitPanes: splitPanes.value
          .map((p) => ({
            size: p.size,
            active: p.active,
            tabs: p.tabs
              .filter((t) => t.kind !== 'output')
              .map((t) => ({
                kind: t.kind,
                path: t.path,
                pageId: t.pageId,
                customUrl: t.customUrl,
                name: t.name,
              })),
          }))
          .filter((p) => p.tabs.length),
        mainSize: mainSize.value,
        sidebarWidth: sidebarWidth.value,
        expandedDirs: lastExpandedDirs,
      }),
    )
  } catch (e) {
    // 忽略隐私模式 / 配额不足导致的写入失败
  }
}

watch(workspaceMode, (mode) => {
  if (mode === 'solo') preloadAIChat()
  saveWorkspaceState()
})
watch([openTabs, activeTabId, splitPanes, mainSize, sidebarWidth], saveWorkspaceState, { deep: true })

let offMenuPush = null
onMounted(async () => {
  offMenuPush = onPush((msg) => {
    if (msg.type === 'menu_update') loadPluginMenus()
    // AI 工作台写盘 / 服务端目录结构变化：立即刷新资源管理器；纯内容写入不刷树。
    else if (msg.type === 'ai_file_changed') refreshFileExplorerSilently()
    else if (msg.type === 'file_changed' && Array.isArray(msg.data?.paths) && msg.data.paths.length) refreshFileExplorerSilently()
  })
  await loadPluginMenus()
  // 先确认 AI 协作库是否已安装：入口与 SOLO 停靠区都依赖它，避免恢复时闪出打不开的面板
  await loadAiCollaborationAvailable()
  // 恢复上次打开的文件标签（含数据库标签）
  const restoredFileIds = []
  const savedFileTabs = Array.isArray(savedWorkspace.fileTabs) ? savedWorkspace.fileTabs : []
  for (const path of savedFileTabs) {
    if (typeof path !== 'string' || !path) continue
    const isDb = isDbOpenable(path)
    const target = isDb ? dbMainPath(path) : path
    const id = isDb ? dbTabId(target) : fileTabId(target)
    if (!tabById(id)) {
      openTabs.value.push({
        id,
        type: isDb ? 'db' : 'file',
        path: target,
        name: target.split('/').pop() || target,
        dirty: false,
      })
    }
    restoredFileIds.push(id)
  }
  // 恢复上次开着的临时词库标签（源码已由 tempDic.js 从浏览器存储里补回）
  const savedTempTabs = Array.isArray(savedWorkspace.tempTabs) ? savedWorkspace.tempTabs : []
  for (const id of savedTempTabs) {
    if (!isTempDicPage(id)) continue
    ensureTempDic(id)
    if (!tabById(id)) openTabs.value.push({ id, type: 'page', name: tempDicTitle(id) })
  }
  // 恢复出数据库标签时立刻取回组件（否则标签内容是空的，要等闲置预加载）
  if (openTabs.value.some((t) => t.type === 'db')) preloadDbBrowser()
  // 恢复拆分窗格里的页面 / 数据库内容（组件都是异步取的）
  for (const pane of splitPanes.value) {
    for (const t of pane.tabs) {
      if (t.kind === 'page') {
        // 旧工作区里的 temp-dic 换成一个新编号；其他临时词库按原编号补回内存文档
        if (t.pageId === 'temp-dic') {
          const oldKey = 'p:' + t.pageId
          t.pageId = createTempDic()
          t.name = tempDicTitle(t.pageId)
          if (pane.active === oldKey) pane.active = 'p:' + t.pageId
        } else if (isTempDicPage(t.pageId)) {
          ensureTempDic(t.pageId)
          if (!t.name) t.name = tempDicTitle(t.pageId)
        }
        loadPanePage(t)
      } else if (t.kind === 'db') preloadDbBrowser()
    }
  }
  const savedActivePath = savedWorkspace.activeFile
  const savedActiveId = savedActivePath
    ? isDbOpenable(savedActivePath)
      ? dbTabId(savedActivePath)
      : fileTabId(savedActivePath)
    : ''
  let page = getPageFromUrl()
  // 桌面端不再有「文件编辑」页，URL 残留时回到默认页
  if (!isMobile.value && page === 'file-manager') page = ''
  // 手机端不提供 AI 协作：URL 残留 ai-chat 时回到文件管理
  if (isMobile.value && page === 'ai-chat') page = ''
  // AI 协作改为左侧常驻面板：URL 残留 ai-chat 时进入 SOLO 并回到默认页（库不存在则不进 SOLO）
  if (!isMobile.value && page === 'ai-chat') {
    if (aiCollaborationAvailable.value) workspaceMode.value = 'solo'
    page = ''
  }
  // 旧链接里的 temp-dic 由 openPage 映射成一份新的内存临时词库
  if (page) openPage(page)
  else if (restoredFileIds.includes(savedActiveId)) activateTab(savedActiveId)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
  // 桌面默认展开「资源管理器」
  if (!isMobile.value) {
    activeSection.value = { type: 'files' }
    sidebarCollapsed.value = false
    loadFileExplorer()
  }
})

onUnmounted(() => {
  if (offMenuPush) offMenuPush()
  closeCtxMenu()
  closeTabCtxMenu()
  stopResize()
  stopAiDockResize()
  stopSidebarResize()
})
</script>

<style scoped>
.background {
  position: fixed;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  z-index: 0;
  pointer-events: none;
}
.background::before {
  content: '';
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  background-image: var(--bg-image, none);
  background-size: cover;
  background-position: center;
  background-repeat: no-repeat;
  opacity: var(--bg-opacity, 1);
}

/* ===== VS Code 外观变量 ===== */
.layout {
  position: relative;
  z-index: 1;
  height: 100vh;
  height: 100dvh;
  display: flex;
  flex-direction: column;
  background: transparent;
  color: var(--vsc-editor-fg);
  --vsc-titlebar-bg: #dddddd;
  --vsc-titlebar-fg: #333333;
  --vsc-activity-bg: #f3f3f3;
  --vsc-activity-fg: #616161;
  --vsc-activity-active: #333333;
  --vsc-sidebar-bg: #f3f3f3;
  --vsc-sidebar-fg: #333333;
  --vsc-sidebar-hover: #e4e4e4;
  --vsc-editor-bg: #ffffff;
  --vsc-editor-fg: #333333;
  --vsc-border: #d4d4d4;
  --vsc-tab-bg: #ececec;
  --vsc-hover: rgba(0, 0, 0, 0.07);
  --vsc-accent: var(--el-color-primary);
}

/* 暗色：中性冷灰层次（标题栏 #222427 / 编辑器 #1a1b1d / 标签栏 #17191a），
   文字用偏冷的灰白，避免默认 VSCode 灰调偏暖、层次发闷。 */
.layout.vsc-dark {
  --vsc-titlebar-bg: #222427;
  --vsc-titlebar-fg: #c9cdd5;
  --vsc-activity-bg: #17191a;
  --vsc-activity-fg: #868d97;
  --vsc-activity-active: #e8ebef;
  --vsc-sidebar-bg: #1e2024;
  --vsc-sidebar-fg: #c6cad2;
  --vsc-sidebar-hover: #26282d;
  --vsc-editor-bg: #1a1b1d;
  --vsc-editor-fg: #d7dade;
  --vsc-border: #2c2f35;
  --vsc-tab-bg: #17191a;
  --vsc-hover: rgba(255, 255, 255, 0.06);
}

/* 配置了自定义背景图时，各面板底色改为半透明，让背景图铺满整个屏幕 */
.layout.has-bg {
  --vsc-titlebar-bg: rgba(221, 221, 221, 0.68);
  --vsc-activity-bg: rgba(243, 243, 243, 0.68);
  --vsc-sidebar-bg: rgba(243, 243, 243, 0.68);
  --vsc-tab-bg: rgba(236, 236, 236, 0.68);
  --vsc-editor-bg: rgba(255, 255, 255, 0.68);
}

.layout.vsc-dark.has-bg {
  --vsc-titlebar-bg: rgba(34, 36, 39, 0.68);
  --vsc-activity-bg: rgba(23, 25, 26, 0.68);
  --vsc-sidebar-bg: rgba(30, 32, 36, 0.68);
  --vsc-tab-bg: rgba(23, 25, 26, 0.68);
  --vsc-editor-bg: rgba(26, 27, 29, 0.68);
}

.layout.has-bg .vsc-editor-body {
  background: var(--vsc-editor-bg);
}

/* ===== 图标按钮 ===== */
.vsc-icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  cursor: pointer;
  font-size: 15px;
}

.vsc-icon-btn:hover {
  background: var(--vsc-hover);
}

/* ===== 主体三栏 ===== */
.vsc-body {
  flex: 1;
  min-height: 0;
  display: flex;
  overflow: hidden;
}

.vsc-activity {
  flex-shrink: 0;
  width: 48px;
  display: flex;
  flex-direction: column;
  align-items: stretch;
  background: var(--vsc-activity-bg);
  color: var(--vsc-activity-fg);
  overflow: hidden;
}

.vsc-activity-list {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
  overflow-x: hidden;
}

/* 活动栏激活指示条：一条独立的竖条随选中项平滑滑动 */
.vsc-activity-indicator {
  position: absolute;
  left: 0;
  top: 0;
  width: 2px;
  background: var(--vsc-activity-active);
  opacity: 0;
  pointer-events: none;
  z-index: 1;
}

.vsc-activity-indicator.is-ready {
  transition:
    transform 0.26s cubic-bezier(0.22, 1, 0.36, 1),
    height 0.26s cubic-bezier(0.22, 1, 0.36, 1),
    opacity 0.18s ease;
}

.vsc-activity-indicator.is-visible {
  opacity: 1;
}

.vsc-activity-footer {
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--vsc-hover);
}

.vsc-activity-btn {
  position: relative;
  width: 48px;
  height: 48px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  border: none;
  background: transparent;
  color: inherit;
  font-size: 22px;
  cursor: pointer;
  opacity: 0.8;
  transition:
    opacity 0.2s ease,
    color 0.2s ease,
    background-color 0.2s ease;
}

.vsc-activity-btn:hover {
  opacity: 1;
  background: var(--vsc-hover);
}

.vsc-activity-btn.active {
  color: var(--vsc-activity-active);
  opacity: 1;
}

.vsc-sidebar {
  flex-shrink: 0;
  width: 220px;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--vsc-sidebar-bg);
  color: var(--vsc-sidebar-fg);
}

/* 侧栏右边缘拖动条：1px 分割线 + 两侧扩展的拖动热区 */
.vsc-sidebar-resizer {
  flex: 0 0 1px;
  min-width: 1px;
  cursor: col-resize;
  background: var(--vsc-border);
  position: relative;
  z-index: 1;
}

.vsc-sidebar-resizer::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: 0;
  left: -3px;
  right: -3px;
}

.vsc-sidebar-resizer:hover {
  background: var(--el-color-primary, #007acc);
}

.vsc-sidebar-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overflow-x: hidden;
  padding-bottom: 8px;
}

.vsc-sidebar-item {
  position: relative;
  width: 100%;
  height: 28px;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 10px 0 16px;
  border: none;
  background: transparent;
  color: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
  transition:
    background-color 0.18s ease,
    box-shadow 0.18s ease,
    color 0.18s ease;
}

/* 左侧细高亮条随选中项淡入/伸缩，切换菜单不再硬切 */
.vsc-sidebar-item::before {
  content: '';
  position: absolute;
  left: 0;
  top: 4px;
  bottom: 4px;
  width: 2px;
  border-radius: 0 2px 2px 0;
  background: var(--el-color-primary, #409eff);
  opacity: 0;
  transform: scaleY(0.4);
  transition:
    opacity 0.2s ease,
    transform 0.24s cubic-bezier(0.22, 1, 0.36, 1);
}

.vsc-sidebar-item:hover {
  background: var(--vsc-sidebar-hover);
}

.vsc-sidebar-item.active {
  background: var(--vsc-sidebar-hover);
  box-shadow: inset 0 0 0 1px rgba(64, 158, 255, 0.45);
}

.vsc-sidebar-item.active::before {
  opacity: 1;
  transform: scaleY(1);
}

.vsc-sidebar-item .el-icon {
  flex-shrink: 0;
  font-size: 15px;
  opacity: 0.85;
  transition: opacity 0.18s ease;
}

.vsc-sidebar-item.active .el-icon {
  opacity: 1;
}

.vsc-sidebar-item-text {
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-sidebar-empty {
  padding: 12px 16px;
  font-size: 12px;
  opacity: 0.55;
}

/* ===== 侧栏资源管理器 ===== */
.vsc-files {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.vsc-files-bar {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 0 6px 6px 10px;
}

/* 模式切换隐藏时刷新按钮仍靠右，不跟着往左跑 */
.vsc-files-bar > .vsc-icon-btn {
  margin-left: auto;
}

.vsc-files-path {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  opacity: 0.7;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-mode-switch {
  flex-shrink: 0;
  --el-switch-on-color: var(--el-color-primary, #409eff);
  --el-switch-off-color: #4a505a;
}

.vsc-files-list {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overflow-x: hidden;
  padding-bottom: 8px;
}

.vsc-file-item {
  width: 100%;
  height: 26px;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px 0 14px;
  border: none;
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
  user-select: none;
  -webkit-user-drag: element;
}

.vsc-file-item:hover {
  background: var(--vsc-sidebar-hover);
}

.vsc-file-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* ===== 拖拽上传 ===== */
.vsc-files-upload {
  flex-shrink: 0;
  padding: 0 10px 6px;
}

.vsc-files-upload-name {
  display: block;
  margin-bottom: 4px;
  font-size: 12px;
  opacity: 0.75;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-file-item.is-drop-target {
  background: rgba(64, 158, 255, 0.16);
  outline: 1px dashed var(--el-color-primary, #409eff);
  outline-offset: -1px;
}

.vsc-drop-mask {
  position: absolute;
  inset: 0;
  z-index: 5;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  border: 2px dashed var(--el-color-primary, #409eff);
  border-radius: 4px;
  background: rgba(0, 0, 0, 0.18);
  color: var(--el-color-primary, #409eff);
  font-size: 13px;
  pointer-events: none;
}

/* ===== 运行和调试 ===== */
.vsc-run {
  flex: 1;
  min-height: 0;
  /* 左右不留内边距：下面四个调试分区要贴边铺满，其余控件用 margin 补回来 */
  padding: 10px 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.vsc-run > * {
  margin-left: 10px;
  margin-right: 10px;
}

/* 分区列表自己贴边，抵消上面那条通用 margin */
.vsc-run > .vsc-dbg-sections {
  margin-left: 0;
  margin-right: 0;
}

.vsc-run-head {
  font-size: 12px;
  opacity: 0.7;
}

.vsc-run-file {
  font-size: 13px;
  word-break: break-all;
}

.vsc-run-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 30px;
  border: none;
  border-radius: 6px;
  background: var(--el-color-primary);
  color: #fff;
  font-size: 13px;
  cursor: pointer;
}

.vsc-run-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

/* 次要按钮：一键打开调试词库，和主按钮「运行当前文件」区分开 */
.vsc-run-btn--ghost {
  background: transparent;
  color: var(--el-text-color-regular);
  border: 1px solid var(--el-border-color);
}

.vsc-run-btn--ghost:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary);
}

.vsc-run-hint {
  font-size: 12px;
  opacity: 0.6;
}

/* ===== 运行和调试：工具栏 + 四个分区（对应 VSCode 调试侧栏） ===== */
.vsc-dbg-toolbar {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
}

.vsc-dbg-toolbar button {
  flex: 1 1 auto;
  height: 26px;
  padding: 0 6px;
  font-size: 12px;
  color: var(--el-text-color-regular);
  background: transparent;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  cursor: pointer;
}

.vsc-dbg-toolbar button:hover:not(:disabled) {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary);
}

.vsc-dbg-toolbar button:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

.vsc-dbg-sections {
  flex: 1;
  min-height: 0;
  overflow: auto;
  display: flex;
  flex-direction: column;
  /* 分区之间不再留缝：去掉卡片后靠分隔线划分，留 gap 会露出两段底色 */
  gap: 0;
}

/* 分区不再是圆角卡片，整条贴边，只在底部留一条分隔线 */
.vsc-dbg-sec {
  flex: none;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.vsc-dbg-sec:last-child {
  border-bottom: none;
}

.vsc-dbg-head {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  padding: 5px 10px;
  font-size: 11px;
  font-weight: 600;
  color: var(--el-text-color-secondary);
  background: var(--el-fill-color-lighter);
  border: none;
  text-align: left;
  cursor: pointer;
}

.vsc-dbg-head:hover {
  background: var(--el-fill-color);
}

.vsc-dbg-caret {
  font-size: 10px;
  transition: transform 0.15s;
}

.vsc-dbg-caret.open {
  transform: rotate(90deg);
}

.vsc-dbg-count {
  margin-left: auto;
  font-size: 11px;
  font-weight: 400;
}

.vsc-dbg-body {
  max-height: 220px;
  overflow: auto;
  padding: 2px 0;
}

.vsc-dbg-empty {
  padding: 10px;
  font-size: 12px;
  text-align: center;
  color: var(--el-text-color-secondary);
}

.vsc-dbg-row {
  display: flex;
  align-items: baseline;
  gap: 6px;
  padding: 2px 10px;
  font-size: 12px;
  line-height: 1.5;
}

.vsc-dbg-row.clickable {
  cursor: pointer;
}

.vsc-dbg-row.clickable:hover {
  background: var(--el-fill-color-light);
}

.vsc-dbg-row.active {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.vsc-dbg-caret-inline {
  flex: none;
  width: 10px;
  font-size: 10px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
}

.vsc-dbg-name {
  flex: 0 1 auto;
  max-width: 55%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.vsc-dbg-val {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--el-color-success);
}

.vsc-dbg-val.is-error {
  color: var(--el-color-danger);
}

.vsc-dbg-line {
  flex: none;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.vsc-dbg-dot {
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #e24b4a;
}

.vsc-dbg-del {
  flex: none;
  width: 14px;
  font-size: 11px;
  text-align: center;
  color: var(--el-text-color-placeholder);
  cursor: pointer;
}

.vsc-dbg-del:hover {
  color: var(--el-color-danger);
}

.vsc-dbg-watch-add {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 4px 10px 6px;
}

.vsc-dbg-watch-input {
  flex: 1;
  min-width: 0;
  height: 24px;
  padding: 0 6px;
  font-size: 12px;
  color: var(--el-text-color-primary);
  background: var(--el-fill-color-blank);
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  outline: none;
}

.vsc-dbg-watch-input:focus {
  border-color: var(--el-color-primary);
}

.vsc-dbg-watch-btn {
  flex: none;
  width: 24px;
  height: 24px;
  font-size: 13px;
  line-height: 1;
  color: var(--el-text-color-regular);
  background: var(--el-fill-color-light);
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  cursor: pointer;
}

.vsc-dbg-watch-btn:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary);
}

/* ===== 资源管理器右键菜单 ===== */
.vsc-file-input-hidden {
  display: none;
}

.vsc-ctx-menu {
  position: fixed;
  z-index: 4000;
  min-width: 150px;
  padding: 4px;
  background: var(--el-bg-color-overlay);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  box-shadow: var(--el-box-shadow-light);
}

.vsc-ctx-item {
  padding: 7px 12px;
  font-size: 13px;
  color: var(--el-text-color-primary);
  border-radius: 6px;
  cursor: pointer;
  white-space: nowrap;
}

.vsc-ctx-item:hover {
  background: var(--el-fill-color-light);
}

.vsc-ctx-danger {
  color: var(--el-color-danger);
}

.vsc-ctx-sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--el-border-color-lighter);
}

/* 箭头旋转跟随目录开合：展开快、收起慢，都带轻微回弹 */
.vsc-file-caret {
  flex-shrink: 0;
  opacity: 0.6;
  transition: transform 0.3s cubic-bezier(0.34, 1.56, 0.64, 1);
}

.vsc-file-caret.expanded {
  transform: rotate(90deg);
  transition: transform 0.18s cubic-bezier(0.34, 1.56, 0.64, 1);
}

.vsc-file-loading {
  flex-shrink: 0;
  opacity: 0.7;
  animation: vsc-file-spin 0.9s linear infinite;
}

@keyframes vsc-file-spin {
  to {
    transform: rotate(360deg);
  }
}

/* ===== 编辑区 ===== */
.vsc-editor {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: row;
  background: transparent;
  overflow: hidden;
}

/* SOLO 模式：编辑区左侧常驻 AI 面板 */
.vsc-ai-dock {
  flex: 0 0 auto;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-right: 1px solid var(--vsc-border);
}

.vsc-ai-dock > * {
  flex: 1;
  min-height: 0;
}

.vsc-ai-resizer {
  flex: 0 0 5px;
  cursor: col-resize;
  background: transparent;
}

.vsc-ai-resizer:hover {
  background: var(--vsc-hover);
}

.vsc-tabs {
  position: relative;
  flex-shrink: 0;
  height: 35px;
  display: flex;
  align-items: stretch;
  background: var(--vsc-tab-bg);
  user-select: none;
}

/* 底部分隔线画在标签下层：激活标签用编辑器底色盖住自己下方那一段，
   视觉上和下方页面连成一体（VS Code 的标签页效果） */
.vsc-tabs::after {
  content: '';
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  height: 1px;
  background: var(--vsc-border);
  pointer-events: none;
}

/* 从底部输出面板拖过来时，整条标签栏提示松开后开新标签 */
.vsc-tabs-drop-hint {
  position: absolute;
  inset: 0;
  z-index: 5;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  border: 1px dashed var(--el-color-primary, #409eff);
  background: var(--vsc-tab-bg);
  color: var(--el-color-primary, #409eff);
  font-size: 12px;
  pointer-events: none;
}

.vsc-tabs-scroll {
  position: relative;
  z-index: 1;
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: stretch;
  overflow-x: auto;
  overflow-y: hidden;
}

.vsc-tab {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  max-width: 200px;
  padding: 0 6px 0 12px;
  border-right: 1px solid var(--vsc-border);
  border-top: 1px solid transparent;
  background: transparent;
  color: var(--vsc-editor-fg);
  font-size: 13px;
  cursor: pointer;
  white-space: nowrap;
  opacity: 0.8;
}

.vsc-tab:hover {
  background: var(--vsc-hover);
  opacity: 1;
}

.vsc-tab.is-active {
  position: relative;
  background: var(--vsc-editor-bg);
  color: var(--vsc-editor-fg);
  opacity: 1;
}

.vsc-tab-icon {
  flex-shrink: 0;
  font-size: 14px;
  opacity: 0.85;
}

.vsc-tab-label {
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-tab-dot {
  flex-shrink: 0;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--el-color-primary, #409eff);
}

.vsc-tab-close {
  flex-shrink: 0;
  width: 18px;
  height: 18px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 3px;
  font-size: 12px;
  opacity: 0;
}

.vsc-tab:hover .vsc-tab-close,
.vsc-tab.is-active .vsc-tab-close {
  opacity: 0.7;
}

.vsc-tab-close:hover {
  background: var(--vsc-hover);
  opacity: 1;
}

.vsc-tabs-actions {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  padding: 0 6px;
  border-left: 1px solid var(--vsc-border);
}

.vsc-split-icon-svg {
  width: 15px;
  height: 15px;
  display: block;
}

.vsc-editor-body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 0;
  position: relative;
}

.vsc-editor-body--flush {
  padding: 0;
  overflow: hidden;
}

/* 数据库标签的宿主：绝对铺满编辑区（vsc-editor-body 已是 relative），
   这样多个库标签叠在同一位置、只显示当前那个，切换不会丢已选的表和 SQL */
.vsc-db-host {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
}

/* 运行输出标签的宿主：和数据库标签一样铺满编辑区 */
.vsc-output-host {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
}

/* 编辑组：每个组有自己的顶部标签栏和编辑区，拆分时左右并排 */
.vsc-editor-groups {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
}

.vsc-editor-groups.is-split {
  overflow-x: auto;
  overflow-y: hidden;
}

.vsc-editor-group {
  flex: 1 1 0;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: transparent;
}

.vsc-editor-groups.is-split .vsc-editor-group {
  min-width: 220px;
}

/* 拖拽标签悬停到可放置的编辑组时高亮 */
.vsc-editor-group.is-drop-target {
  box-shadow: inset 0 0 0 2px var(--el-color-primary, #007acc);
}

/* 编辑组之间的分隔条：只占 1px 边框，拖动热区用伪元素向外扩，避免出现 5px 空隙 */
.vsc-group-resizer {
  flex: 0 0 1px;
  min-width: 1px;
  cursor: col-resize;
  background: var(--vsc-border);
  position: relative;
  z-index: 1;
}

.vsc-group-resizer::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: 0;
  left: -3px;
  right: -3px;
}

.vsc-group-resizer:hover {
  background: var(--el-color-primary, #007acc);
}

/* ===== 移动端顶部菜单栏 ===== */
.vsc-topbar {
  flex-shrink: 0;
  height: 46px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 8px;
  background: var(--vsc-titlebar-bg);
  color: var(--vsc-titlebar-fg);
  border-bottom: 1px solid var(--vsc-border);
}

.vsc-topbar-title {
  flex: 1;
  min-width: 0;
  font-size: 15px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* ===== 移动端菜单抽屉 ===== */
.mobile-drawer-body {
  display: flex;
  flex-direction: column;
  min-height: 100%;
}

.mobile-drawer-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 12px 16px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  margin-bottom: 8px;
}

.mobile-drawer-logo {
  font-size: 18px;
  font-weight: 700;
  color: var(--el-color-primary);
}

.mobile-menu {
  border-right: none;
  --el-menu-bg-color: transparent;
  --el-menu-hover-bg-color: transparent;
}

.mobile-menu :deep(.el-menu-item),
.mobile-menu :deep(.el-sub-menu__title) {
  transition:
    background-color 0.2s ease,
    color 0.2s ease;
}

.mobile-drawer-footer {
  margin-top: auto;
  padding-top: 8px;
  border-top: 1px solid var(--el-border-color-lighter);
  display: flex;
  flex-direction: column;
  align-items: stretch;
}

.mobile-drawer-footer :deep(.el-button) {
  justify-content: flex-start;
  margin: 0;
  padding: 8px 12px;
}

/* ===== 左侧菜单过渡动画 ===== */

/* 文件树展开 / 收起：子项弹性弹出，展开快、收起慢一点 */
.vsc-file-tree-enter-active {
  transition:
    opacity 0.16s ease-out,
    transform 0.22s cubic-bezier(0.34, 1.56, 0.64, 1);
  transform-origin: left center;
}

.vsc-file-tree-leave-active {
  position: absolute;
  left: 0;
  width: 100%;
  pointer-events: none;
  transition:
    opacity 0.26s ease-in,
    transform 0.32s cubic-bezier(0.34, 1.3, 0.64, 1);
  transform-origin: left center;
}

.vsc-file-tree-enter-from {
  opacity: 0;
  transform: translateX(-12px) scaleY(0.55);
}

.vsc-file-tree-leave-to {
  opacity: 0;
  transform: translateX(-8px) scaleY(0.7);
}

/* 下方行让位时跟着一起弹性滑开 / 合拢 */
.vsc-file-tree-move {
  transition: transform 0.28s cubic-bezier(0.34, 1.56, 0.64, 1);
}

/* 侧栏内容切换：先淡出再淡入，带轻微横向位移，避免内容硬跳 */
.vsc-side-enter-active {
  transition:
    opacity 0.22s ease,
    transform 0.22s cubic-bezier(0.22, 1, 0.36, 1);
}

.vsc-side-leave-active {
  transition:
    opacity 0.12s ease,
    transform 0.12s ease;
}

.vsc-side-enter-from {
  opacity: 0;
  transform: translateX(10px);
}

.vsc-side-leave-to {
  opacity: 0;
  transform: translateX(-6px);
}

/* 侧栏折叠 / 展开：只在切换瞬间做宽度过渡，拖动改宽时没有过渡类，跟手不拖影 */
.vsc-sidebar-collapse-enter-active,
.vsc-sidebar-collapse-leave-active {
  transition:
    width 0.24s cubic-bezier(0.22, 1, 0.36, 1),
    opacity 0.2s ease;
  overflow: hidden;
}

.vsc-sidebar-collapse-enter-from,
.vsc-sidebar-collapse-leave-to {
  width: 0 !important;
  opacity: 0;
}

/* 折叠过程中让内容保持原宽度被裁切，不随外壳一起挤压换行 */
.vsc-sidebar-collapse-enter-active > *,
.vsc-sidebar-collapse-leave-active > * {
  min-width: var(--vsc-sidebar-width);
}

.vsc-sidebar-resizer.vsc-sidebar-collapse-enter-from,
.vsc-sidebar-resizer.vsc-sidebar-collapse-leave-to {
  flex-basis: 0 !important;
  min-width: 0 !important;
}

@media (prefers-reduced-motion: reduce) {
  .vsc-activity-indicator,
  .vsc-activity-btn,
  .vsc-sidebar-item,
  .vsc-sidebar-item::before,
  .vsc-sidebar-item .el-icon,
  .vsc-file-caret,
  .vsc-file-tree-enter-active,
  .vsc-file-tree-leave-active,
  .vsc-file-tree-move,
  .vsc-side-enter-active,
  .vsc-side-leave-active,
  .vsc-sidebar-collapse-enter-active,
  .vsc-sidebar-collapse-leave-active,
  .mobile-menu :deep(.el-menu-item),
  .mobile-menu :deep(.el-sub-menu__title) {
    transition: none !important;
  }
}

</style>
