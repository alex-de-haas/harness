import type { ComponentProps, ReactNode } from 'react'
import { cva, type VariantProps } from 'class-variance-authority'
import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'
import { Dialog } from 'radix-ui'
import { LoaderCircle, PanelsTopLeft, RotateCw, X } from 'lucide-react'

export const cn = (...args: ClassValue[]) => twMerge(clsx(args))

// ReUI Free Badge, adapted to the app palette. See public/NOTICES.txt.
const badgeVariants = cva(
  'relative inline-flex shrink-0 items-center justify-center w-fit border border-transparent font-medium whitespace-nowrap rounded-md px-1.5 text-xs h-5 min-w-5 gap-1',
  { variants: { variant: {
    secondary: 'bg-soft text-muted',
    warning: 'text-caution bg-caution/10',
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
        normal: 'h-9 px-4', sm: 'h-8 px-2 gap-1.5 text-[13px]', icon: 'size-8', xs: 'size-7',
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

export function Logo() {
  return <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-slate-900 text-lime-400">
    <PanelsTopLeft className="size-5" />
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
