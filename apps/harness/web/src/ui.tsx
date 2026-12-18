import { createContext, useContext, useState, type ComponentProps, type ReactNode } from 'react'
import { cva, type VariantProps } from 'class-variance-authority'
import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'
import { Dialog } from 'radix-ui'
import { Blocks, Bot, LoaderCircle, RotateCw, X } from 'lucide-react'

export const cn = (...args: ClassValue[]) => twMerge(clsx(args))

// ReUI Free Badge, adapted to the app palette. See public/NOTICES.txt.
const badgeVariants = cva(
  'relative inline-flex shrink-0 items-center justify-center w-fit border border-transparent font-medium whitespace-nowrap rounded-md px-1.5 text-xs h-5 min-w-5 gap-1',
  { variants: { variant: {
    secondary: 'bg-soft text-muted',
    warning: 'text-caution bg-amber-400/15',
    success: 'text-active bg-active/10',
    destructive: 'text-danger bg-danger/10',
  } }, defaultVariants: { variant: 'secondary' } },
)
export function Badge({ className, variant, ...props }: ComponentProps<'span'> & VariantProps<typeof badgeVariants>) {
  return <span data-slot="badge" className={cn(badgeVariants({ variant }), className)} {...props} />
}

// shadcn/ui Button, reduced variant set. See public/NOTICES.txt.
const buttonVariants = cva(
  'inline-flex shrink-0 items-center justify-center gap-2 rounded-lg text-sm font-medium whitespace-nowrap transition-colors disabled:opacity-50 disabled:pointer-events-none',
  {
    variants: {
      variant: {
        primary: 'bg-brand text-slate-950 hover:bg-brand/80 font-semibold',
        destructive: 'bg-red-700 text-white hover:bg-red-800',
        outline: 'border bg-paper hover:bg-soft',
        ghost: 'text-muted hover:bg-soft hover:text-ink',
      },
      size: {
        normal: 'h-9 px-3', sm: 'min-h-[30px] px-[9px] gap-1.5 text-[13px]', icon: 'size-[30px]', xs: 'size-7',
      },
    },
    defaultVariants: { variant: 'primary', size: 'normal' },
  },
)

type ButtonProps = ComponentProps<'button'> & VariantProps<typeof buttonVariants>

export function Button({ className, variant, size, type = 'button', ...props }: ButtonProps) {
  return <button type={type} className={cn(buttonVariants({ variant, size }), className)} {...props} />
}

export function IconButton({ title, ...props }: ButtonProps & { title: string }) {
  return <Button variant="ghost" size="icon" title={title} aria-label={title} {...props} />
}

export function Logo({ className }: { className?: string }) {
  return <img alt="" className={cn('size-8 shrink-0 rounded-lg ring-1 ring-line', className)} src="/harness.svg" />
}

export type Appearance = { apps: Record<string, { name?: string; icon?: string }>; origin: string }
export const Directory = createContext<Appearance | undefined>(undefined)

// An installed application may declare an external icon. Only load versioned
// Core-hosted assets, with no referrer and no Harness token.
export function iconSource(directory?: Appearance, id?: string) {
  if (!id || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(id)) return
  const path = directory?.apps?.[id]?.icon
  if (!directory || !path?.startsWith('/api/apps/' + id + '/assets/')) return
  try {
    const url = new URL(path, directory.origin)
    if (/^https?:$/.test(url.protocol) && url.origin === new URL(directory.origin).origin &&
      url.pathname.startsWith('/api/apps/' + id + '/assets/')) return url.href
  } catch { /* Missing or unusable assets use the built-in icon. */ }
}

export function ProviderIcon({ appId, className }: { appId?: string; className?: string }) {
  return <AppIcon appId={appId} className={className} fallback={Bot} />
}

export function AppIcon({ appId, className, fallback: Icon = Blocks }: {
  appId?: string; className?: string; fallback?: typeof Blocks
}) {
  const src = iconSource(useContext(Directory), appId)
  const [failed, fail] = useState('')
  return <span className={cn('grid size-[26px] shrink-0 place-items-center overflow-hidden rounded-[7px] ring-1 ring-line',
    src && failed !== src ? 'bg-white' : 'bg-paper text-muted', className)}>
    {src && failed !== src ? <img alt="" src={src} referrerPolicy="no-referrer" loading="lazy"
      className="size-full object-contain" onError={() => fail(src)} /> : <Icon className="size-[64%]" />}
  </span>
}

export function Modal({ title, close, children }: { title: string; close: () => void; children: ReactNode }) {
  return <Dialog.Root open onOpenChange={open => { if (!open) close() }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-30 bg-slate-950/45 backdrop-blur-xs" />
      <Dialog.Content className="modal" aria-describedby={undefined}>
        <header className="flex items-center justify-between border-b px-5 py-3">
          <Dialog.Title className="text-base font-semibold">{title}</Dialog.Title>
          <IconButton title="Закрыть" onClick={close}><X /></IconButton>
        </header>
        <div className="overflow-auto p-5">{children}</div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
}

export function Loading() {
  return <div role="status" className="m-auto flex items-center gap-2 p-6 text-muted">
    <LoaderCircle className="motion-safe:animate-spin" /> Загрузка…
  </div>
}

export function Retry({ error, refresh }: { error: Error; refresh: () => void }) {
  return <div role="alert" className="m-auto flex flex-wrap items-center justify-center gap-1 p-3 text-center text-sm text-danger">
    {error.message}<Button variant="ghost" size="sm" onClick={refresh}><RotateCw />Повторить</Button>
  </div>
}
