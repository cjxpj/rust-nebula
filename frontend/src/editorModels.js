/**
 * 编辑器共享 model。
 *
 * 同一个文件在主编辑组和拆分窗格里同时打开时，如果各自 create 一个 model，
 * 两边就是互不相干的副本：左边敲字右边不动，保存也只影响自己那份。
 * 这里按文件路径维护一份 ITextModel，多个 Monaco 编辑器 setModel 到同一个对象，
 * 内容、撤销栈、光标位置都天然同步（和 VSCode 的行为一致）。
 *
 * 生命周期用引用计数：最后一个使用它的编辑器卸载后才 dispose。
 */
import * as monaco from 'monaco-editor/esm/vs/editor/editor.api'

const models = new Map() // path -> ITextModel
const refs = new Map() // ITextModel -> 引用数

function uriFor(path) {
  return monaco.Uri.parse('file:///' + encodeURI(path))
}

/** 取（或创建）某个文件的共享 model，并把引用计数 +1 */
export function acquireModel(path, value, language) {
  if (!path) return null
  let model = models.get(path)
  if (!model || model.isDisposed()) {
    model = monaco.editor.createModel(
      value || '',
      language || 'plaintext',
      uriFor(path),
    )
    models.set(path, model)
    refs.set(model, 0)
  }
  refs.set(model, (refs.get(model) || 0) + 1)
  return model
}

/** 引用计数 -1，归零时销毁 model */
export function releaseModel(path) {
  const model = models.get(path)
  if (!model) return
  const left = (refs.get(model) || 1) - 1
  if (left > 0) {
    refs.set(model, left)
    return
  }
  refs.delete(model)
  models.delete(path)
  if (!model.isDisposed()) model.dispose()
}

/** 只看不建：已有共享 model 时返回它 */
export function peekModel(path) {
  const model = models.get(path)
  return model && !model.isDisposed() ? model : null
}

/** 已有共享 model 的当前文本；没有则返回 null（区分「空文件」和「没有 model」） */
export function peekModelText(path) {
  const model = peekModel(path)
  return model ? model.getValue() : null
}
