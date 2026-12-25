import symbolDark from '../assets/brand/symbol-dark.svg'
import symbolLight from '../assets/brand/symbol-light.svg'

export default function Brand({ size = 28 }: { size?: number }) {
  return (
    <span className="flex items-center gap-2.5">
      <picture>
        <source srcSet={symbolDark} media="(prefers-color-scheme: dark)" />
        <img src={symbolLight} alt="" width={size} height={size} />
      </picture>
      <span className={`font-display font-bold ${size < 28 ? 'text-[22px]' : 'text-[27px]'} leading-none uppercase tracking-[0.045em] text-ink`}>
        RustyDrive
      </span>
    </span>
  )
}
