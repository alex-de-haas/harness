import { useSyncExternalStore } from 'react'
import { Check, Monitor, Moon, Sun } from 'lucide-react'
import { DropdownMenu } from 'radix-ui'
import { IconButton } from './ui'

const choices = {
  system: { name: 'Системная', icon: Monitor },
  light: { name: 'Светлая', icon: Sun },
  dark: { name: 'Тёмная', icon: Moon },
}
type Preference = keyof typeof choices
type Theme = { theme: 'light' | 'dark'; preference: Preference; managed: boolean }

declare global {
  interface Window {
    harnessTheme: {
      getSnapshot: () => Theme
      subscribe: (notify: () => void) => () => void
      select: (preference: Preference) => void
    }
  }
}

export function useTheme() {
  return useSyncExternalStore(window.harnessTheme.subscribe, window.harnessTheme.getSnapshot)
}

export function ThemeMenu() {
  const { preference, managed } = useTheme()
  if (managed) return null
  const { name, icon: Icon } = choices[preference]
  return <DropdownMenu.Root>
    <DropdownMenu.Trigger asChild>
      <IconButton title={'Тема · ' + name}><Icon /></IconButton>
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal>
      <DropdownMenu.Content className="menu" align="end" side="top" sideOffset={4}>
        <DropdownMenu.RadioGroup value={preference}>
          {(Object.keys(choices) as Preference[]).map(key => {
            const { icon: Option, name } = choices[key]
            return <DropdownMenu.RadioItem key={key} value={key} onSelect={() => window.harnessTheme.select(key)}>
              <Option />{name}
              <DropdownMenu.ItemIndicator className="ml-auto"><Check /></DropdownMenu.ItemIndicator>
            </DropdownMenu.RadioItem>
          })}
        </DropdownMenu.RadioGroup>
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>
}
