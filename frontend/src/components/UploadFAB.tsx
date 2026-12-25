import { Folder, Upload } from 'iconoir-react'
import { iconButton } from '../lib/ui'

interface UploadFABProps {
  onClick: () => void
  onFolderClick: () => void
}

export default function UploadFAB({ onClick, onFolderClick }: UploadFABProps) {
  return (
    <div className="fixed right-4 bottom-20 z-[40] md:hidden flex flex-col items-end gap-2">
      <button
        onClick={onFolderClick}
        className={`${iconButton} !size-12 bg-surface border border-rule-strong shadow-lg`}
        title="Upload folder"
        aria-label="Upload folder"
      >
        <Folder width={22} height={22} strokeWidth={1.8} />
      </button>
      <button
        onClick={onClick}
        className="flex items-center gap-[9px] h-14 pl-4 pr-5 rounded-[15px] rounded-br-none [clip-path:polygon(0_0,100%_0,100%_calc(100%-13px),calc(100%-13px)_100%,0_100%)] bg-accent text-on-accent text-[16px] font-semibold active:scale-[0.97] transition"
        aria-label="Upload files"
      >
        <Upload width={22} height={22} strokeWidth={1.8} />
        Upload
      </button>
    </div>
  )
}
