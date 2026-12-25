import { Upload } from 'iconoir-react'

interface UploadFABProps {
  onClick: () => void
}

export default function UploadFAB({ onClick }: UploadFABProps) {
  return (
    <button
      onClick={onClick}
      className="fixed right-4 bottom-20 z-[40] md:hidden flex items-center gap-[9px] h-14 pl-4 pr-5 rounded-[15px] rounded-br-none [clip-path:polygon(0_0,100%_0,100%_calc(100%-13px),calc(100%-13px)_100%,0_100%)] bg-accent text-on-accent text-[16px] font-semibold active:scale-[0.97] transition"
      aria-label="Upload files"
    >
      <Upload width={22} height={22} strokeWidth={1.8} />
      Upload
    </button>
  )
}
