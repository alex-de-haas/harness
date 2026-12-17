import type { ComponentProps, ReactNode } from 'react'
import { Check, ChevronDown, ChevronUp, Circle } from 'lucide-react'
import { Checkbox as CheckboxPrimitive, RadioGroup as RadioPrimitive, Select as SelectPrimitive } from 'radix-ui'
import { cn } from './ui'

// ReUI Free form controls, adapted to the Harness palette and sizes. See public/NOTICES.txt.
const field = cn(
  'w-full min-w-0 rounded-md border border-input bg-paper px-3 text-sm font-normal text-ink shadow-xs shadow-black/5',
  'transition-shadow placeholder:text-muted focus-visible:border-active focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-active/25',
  'disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger',
)

export function Input({ className, ...props }: ComponentProps<'input'>) {
  return <input data-slot="input" className={cn(field, 'block h-9', className)} {...props} />
}

export function Textarea({ className, ...props }: ComponentProps<'textarea'>) {
  return <textarea data-slot="textarea" className={cn(field, 'block py-2', className)} {...props} />
}

type SelectProps<T extends string> = {
  value: T | ''
  onValueChange: (value: T) => void
  options: readonly { value: T; label: string; disabled?: boolean }[]
  placeholder?: string
  disabled?: boolean
  required?: boolean
  'aria-label'?: string
  className?: string
  icon?: ReactNode
}

export function Select<T extends string>({
  value, onValueChange, options, placeholder, disabled, required, className, icon, ...props
}: SelectProps<T>) {
  const selected = options.find(option => option.value === value)
  function choose(next: string) {
    const option = options.find(item => item.value === next)
    if (option && !option.disabled) onValueChange(option.value)
  }
  return <SelectPrimitive.Root value={selected?.value ?? ''} onValueChange={choose} disabled={disabled || !options.length} required={required}>
    <SelectPrimitive.Trigger data-slot="select-trigger" {...props}
      className={cn(field, 'flex h-9 items-center gap-2 text-left [&>span]:truncate', !selected && 'text-muted', className)}>
      {icon}
      {/* An empty value can be a selectable default, such as “Без профиля”. */}
      <SelectPrimitive.Value data-slot="select-value" placeholder={selected?.label ?? placeholder} />
      <SelectPrimitive.Icon asChild><ChevronDown className="ml-auto text-muted" /></SelectPrimitive.Icon>
    </SelectPrimitive.Trigger>
    <SelectPrimitive.Portal>
      <SelectPrimitive.Content data-slot="select-content" position="popper" sideOffset={5} collisionPadding={8}
        className="relative z-50 max-h-[min(24rem,var(--radix-select-content-available-height))] max-w-[var(--radix-select-content-available-width)] min-w-[var(--radix-select-trigger-width)] overflow-hidden rounded-md border bg-paper text-ink shadow-md">
        <SelectPrimitive.ScrollUpButton className="flex justify-center py-1"><ChevronUp /></SelectPrimitive.ScrollUpButton>
        <SelectPrimitive.Viewport className="p-1">
          {options.map(option => <SelectPrimitive.Item data-slot="select-item" key={option.value}
            value={option.value} disabled={option.disabled}
            className="relative flex cursor-pointer items-center rounded-sm py-1.5 pr-2 pl-8 text-sm wrap-anywhere outline-none select-none data-disabled:pointer-events-none data-disabled:opacity-50 data-highlighted:bg-soft">
            <SelectPrimitive.ItemIndicator className="absolute left-2 text-active"><Check /></SelectPrimitive.ItemIndicator>
            <SelectPrimitive.ItemText>{option.label}</SelectPrimitive.ItemText>
          </SelectPrimitive.Item>)}
        </SelectPrimitive.Viewport>
        <SelectPrimitive.ScrollDownButton className="flex justify-center py-1"><ChevronDown /></SelectPrimitive.ScrollDownButton>
      </SelectPrimitive.Content>
    </SelectPrimitive.Portal>
  </SelectPrimitive.Root>
}

const choice = cn(
  'grid size-4.5 shrink-0 place-items-center border border-input bg-paper text-slate-950',
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-active focus-visible:ring-offset-2 focus-visible:ring-offset-paper',
  'disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:border-brand data-[state=checked]:bg-brand',
)

export function Checkbox({ className, ...props }: ComponentProps<typeof CheckboxPrimitive.Root>) {
  return <CheckboxPrimitive.Root data-slot="checkbox" className={cn(choice, 'rounded-md', className)} {...props}>
    <CheckboxPrimitive.Indicator><Check className="size-3.5" /></CheckboxPrimitive.Indicator>
  </CheckboxPrimitive.Root>
}

export function RadioGroup({ className, ...props }: ComponentProps<typeof RadioPrimitive.Root>) {
  return <RadioPrimitive.Root data-slot="radio-group" className={cn('grid gap-2', className)} {...props} />
}

export function RadioGroupItem(props: ComponentProps<typeof RadioPrimitive.Item>) {
  return <RadioPrimitive.Item data-slot="radio-group-item" className={cn(choice, 'rounded-full')} {...props}>
    <RadioPrimitive.Indicator><Circle className="size-2 fill-current" /></RadioPrimitive.Indicator>
  </RadioPrimitive.Item>
}
