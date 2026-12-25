import { UploadSquare } from 'iconoir-react'

interface DropZoneProps {
  visible: boolean
  targetPath: string
}

export default function DropZone({ visible, targetPath }: DropZoneProps) {
  if (!visible) return null

  return (
    <div className="absolute inset-0 z-50 bg-ground/95 p-4">
      <div className="w-full h-full rounded-2xl border-2 border-dashed border-accent bg-accent-tint flex items-center justify-center flex-col gap-3">
        <UploadSquare width={48} height={48} strokeWidth={1.5} className="text-accent" />
        <p className="font-display font-semibold text-[30px] leading-none text-ink">Drop to upload</p>
        <p className="font-mono text-[13px] text-ink-2">/{targetPath}</p>
      </div>
    </div>
  )
}
