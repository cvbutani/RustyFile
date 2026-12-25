import { useState, useCallback, useRef, type DragEvent } from 'react'
import { droppedTree, treeFromFiles, type UploadTree } from '../lib/uploadTree'

export function useDragDrop(onSelected: (tree: UploadTree | Promise<UploadTree>) => void) {
  const [isDragging, setIsDragging] = useState(false)
  const dragCounter = useRef(0)

  const onDragEnter = useCallback((e: DragEvent) => {
    e.preventDefault()
    dragCounter.current++
    setIsDragging(true)
  }, [])

  const onDragLeave = useCallback((e: DragEvent) => {
    e.preventDefault()
    dragCounter.current--
    if (dragCounter.current === 0) {
      setIsDragging(false)
    }
  }, [])

  const onDragOver = useCallback((e: DragEvent) => {
    e.preventDefault()
  }, [])

  const onDrop = useCallback(
    (e: DragEvent) => {
      e.preventDefault()
      dragCounter.current = 0
      setIsDragging(false)
      // Text and links dragged within the page are not uploads.
      if (!e.dataTransfer.types.includes('Files')) return
      onSelected(droppedTree(e.dataTransfer))
    },
    [onSelected],
  )

  const pick = useCallback(
    (folder: boolean) => {
      const input = document.createElement('input')
      input.type = 'file'
      input.multiple = true
      input.webkitdirectory = folder
      input.onchange = () => {
        const files = Array.from(input.files ?? [])
        if (files.length > 0) {
          onSelected(treeFromFiles(files))
        }
      }
      input.click()
    },
    [onSelected],
  )
  const uploadFromPicker = useCallback(() => pick(false), [pick])
  const uploadFolderFromPicker = useCallback(() => pick(true), [pick])

  return {
    isDragging,
    dragHandlers: { onDragEnter, onDragLeave, onDragOver, onDrop },
    uploadFromPicker,
    uploadFolderFromPicker,
  }
}
