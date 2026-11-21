import type { ComponentPropsWithoutRef } from 'react'

type SVGProps = ComponentPropsWithoutRef<'svg'>
function icon(d: string) {
  return function Icon(props: SVGProps) {
    return <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" {...props}><path d={d}/></svg>
  }
}
export const ArrowDown = icon('M12 4v15m-6-6 6 6 6-6')
export const ArrowLeft = icon('M20 12H5m6-6-6 6 6 6')
export const ArrowRight = icon('M4 12h15m-6-6 6 6-6 6')
export const Braces = icon('M9 5H7a2 2 0 0 0-2 2v2l-2 3 2 3v2a2 2 0 0 0 2 2h2m6-14h2a2 2 0 0 1 2 2v2l2 3-2 3v2a2 2 0 0 1-2 2h-2')
export const Check = icon('m5 12 4 4L19 6')
export const CircleAlert = icon('M21 12a9 9 0 1 0-18 0 9 9 0 0 0 18 0Zm-9-4v5m0 3h.01')
export const CircleDot = icon('M21 12a9 9 0 1 0-18 0 9 9 0 0 0 18 0Zm-8 0a1 1 0 1 0-2 0 1 1 0 0 0 2 0Z')
export const Clock3 = icon('M21 12a9 9 0 1 0-18 0 9 9 0 0 0 18 0Zm-9-5v5h4')
export const Eye = icon('M2 12s3-6 10-6 10 6 10 6-3 6-10 6-10-6-10-6Zm13 0a3 3 0 1 0-6 0 3 3 0 0 0 6 0Z')
export const Folder = icon('M3 7h7l2 2h9v10H3z')
export const GitBranch = icon('M6 3v12a3 3 0 1 0 3 3m9-12a3 3 0 1 0-3 3v2a7 7 0 0 1-7 7')
export const Link2 = icon('M10 13a4 4 0 0 0 6 0l4-4a4 4 0 0 0-6-6l-2 2m2 6a4 4 0 0 0-6 0l-4 4a4 4 0 0 0 6 6l2-2')
export const LockKeyhole = icon('M6 10h12v11H6zm2 0V7a4 4 0 0 1 8 0v3m-4 4v3')
export const Radio = icon('M13 12a1 1 0 1 0-2 0 1 1 0 0 0 2 0Zm4-4a6 6 0 0 1 0 8M7 8a6 6 0 0 0 0 8M20 5a10 10 0 0 1 0 14M4 5a10 10 0 0 0 0 14')
export const RefreshCw = icon('M20 11a8 8 0 1 0-2 6m2-12v6h-6')
export const Terminal = icon('M4 5h16v14H4zm3 4 3 3-3 3m5 0h5')
export const UsersRound = icon('M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2m20 0v-2a4 4 0 0 0-3-4m-5-8a4 4 0 1 0-8 0 4 4 0 0 0 8 0Zm5-4a4 4 0 1 1 0 8')
export const WifiOff = icon('M3 9a15 15 0 0 1 18 0m-15 4a10 10 0 0 1 12 0M9 17a5 5 0 0 1 6 0m-3 4h.01M3 3l18 18')

export const ChevronDown = icon('m5 9 7 7 7-7')
export const ChevronRight = icon('m9 5 7 7-7 7')
export const CopyIcon = icon('M6 5h12v12H6zm12 3h3v12H9v-3')
