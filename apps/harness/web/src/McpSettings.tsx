import { useState } from 'react'
import { Check, ChevronRight, CircleHelp, ExternalLink, RotateCw, Save, X } from 'lucide-react'
import { Popover } from 'radix-ui'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { Badge, Button, IconButton, Loading, Retry, cn } from './ui'

type Mode = 'run' | 'ask' | 'disabled'
type Rule = { mode: Mode; definition: string }
type Access = { enabled: boolean; identity: string; rules: Record<string, Rule> }
type Policy = { default: 'run' | 'ask'; targets: Record<string, Access> }
type Settings = { policy: Policy; revision: string }
type Tool = { name: string; description?: string; definition: string; group: string; blocked?: string }
type Target = {
  id: string; name: string; offered: boolean; identity: string; denied: string[]; ready: boolean; tools?: Tool[]; permissionsUnknown?: boolean
}
type Provider = { name: string; core?: boolean; apps?: boolean; workflow?: boolean }
type Catalog = Settings & { directory: string; providers: Provider[]; targets: Target[] }
type Row = Tool & { effective: Mode; rule?: Rule; stale: boolean; denied: boolean }
const modes = ['run', 'ask', 'disabled'] as const
const labels = { run: 'Разрешено', ask: 'Спрашивать', disabled: 'Отключено' }
const icons = { run: Check, ask: CircleHelp, disabled: X }
const colors = { run: 'success', ask: 'warning', disabled: 'secondary' } as const

function rows(target: Target, access: Access | undefined, fallback: Mode, capable: boolean): Row[] {
  const available = target.ready && target.offered && capable && access?.enabled && access.identity === target.identity
  return (target.tools ?? []).map(tool => {
    const rule = access && Object.hasOwn(access.rules, tool.name) ? access.rules[tool.name] : undefined
    const stale = rule?.mode === 'run' && rule.definition !== tool.definition
    const denied = target.denied.includes(tool.name)
    const effective = !available || denied || tool.blocked ? 'disabled' : stale ? 'ask' : rule?.mode ?? fallback
    return { ...tool, rule, stale, denied, effective }
  })
}

function Counts({ items }: { items: Row[] }) {
  return <span className="ml-auto flex shrink-0 gap-1">
    {modes.map(mode => {
      const Icon = icons[mode]
      const count = items.filter(t => t.effective === mode).length
      return <Badge key={mode} variant={colors[mode]} className="gap-1" title={labels[mode]} aria-label={labels[mode] + ' ' + count}>
        <Icon className="size-3" />{count}
      </Badge>
    })}
  </span>
}

function ToolName({ item }: { item: Row }) {
  const [open, show] = useState(false)
  if (!item.description) return <code>{item.name}</code>
  return <Popover.Root open={open} onOpenChange={show} modal={false}>
    <Popover.Anchor asChild>
      <button type="button" className="cursor-help text-left font-mono underline decoration-dotted underline-offset-4"
        aria-label={item.name} aria-expanded={open} onFocus={() => show(true)} onBlur={() => show(false)}
        onMouseEnter={() => show(true)} onMouseLeave={() => show(false)} onClick={() => show(true)}>{item.name}</button>
    </Popover.Anchor>
    <Popover.Portal>
      <Popover.Content side="top" sideOffset={6} collisionPadding={14} onOpenAutoFocus={e => e.preventDefault()}
        onCloseAutoFocus={e => e.preventDefault()} className="z-50 max-h-56 w-[min(84vw,340px)] overflow-auto rounded-lg border bg-paper p-3 text-xs leading-relaxed wrap-anywhere shadow-lg">
        {item.description}
      </Popover.Content>
    </Popover.Portal>
  </Popover.Root>
}

function Group({ title, items, children, expanded }: {
  title: string; items?: Row[]; children: React.ReactNode; expanded: boolean
}) {
  const [open, toggle] = useState(expanded)
  return <section>
    <button type="button" aria-expanded={open} onClick={() => toggle(!open)}
      className="flex min-h-10 w-full items-center gap-1.5 rounded-lg px-1 text-left hover:bg-soft">
      <ChevronRight className={cn('size-3.5 text-muted', open && 'rotate-90')} />
      <span className="font-medium wrap-anywhere">{title}</span>
      {items ? <Counts items={items} /> : <span className="ml-auto text-xs text-caution">Нет данных</span>}
    </button>
    {open && children}
  </section>
}

function AccessRequest({ directory, target, tool, refresh }: {
  directory: string; target: Target; tool?: string; refresh: () => void
}) {
  const [url, setUrl] = useState('')
  const { busy, run } = useAction()
  if (url) return <div className="flex flex-wrap items-center gap-2">
    <a className="flex items-center gap-1 text-active underline" href={url} target="_blank" rel="noopener noreferrer">
      Подтвердить в Core <ExternalLink />
    </a>
    <IconButton title="Проверить доступ" onClick={refresh}><RotateCw /></IconButton>
  </div>
  return <Button size="sm" disabled={busy} variant="outline" onClick={() => run(async () => {
    const review = await api<{ approvalUrl: string }>('mcp/access', 'POST', { directory, id: target.id, tool })
    setUrl(review.approvalUrl)
  })}>Запросить доступ</Button>
}

function targetStatus(target: Target, capable: boolean) {
  if (!target.ready) return 'Приложение недоступно'
  if (!target.offered) return 'Нужен доступ в Core'
  if (!capable) return 'Провайдер не поддерживает эти инструменты или недоступен'
  if (!target.tools) return 'Не удалось загрузить каталог'
  return ''
}

function getAccess(policy: Policy, id: string) {
  return Object.hasOwn(policy.targets, id) ? policy.targets[id] : undefined
}

function Editor({ catalog, refresh }: { catalog: Catalog; refresh: () => void }) {
  const [draft, setDraft] = useState<Settings>()
  const [saved, remember] = useState<Settings & { previous: string }>()
  const [query, search] = useState('')
  const [custom, onlyCustom] = useState(false)
  const [filter, setFilter] = useState<Mode>()
  const [provider, preview] = useState(0)
  const { busy, run } = useAction()
  const current = saved?.previous === catalog.revision ? saved : catalog
  const { policy, revision } = draft ?? current
  const change = (next: Policy) => setDraft({ policy: next, revision })
  const pick = catalog.providers[provider]
  const sources = catalog.targets.map(target => {
    const access = getAccess(policy, target.id)
    const capable = (target.id === 'harness:delegation' ? pick?.workflow :
      target.id === 'hosty:core' ? pick?.core : pick?.apps) === true
    return { target, access, status: targetStatus(target, capable), items: rows(target, access, policy.default, capable) }
  })
  const all = sources.flatMap(source => source.items)
  const disabled = all.filter(t => t.effective === 'disabled').length
  const incomplete = sources.some(s => !s.target.tools || s.target.permissionsUnknown) || !pick || pick.core == null
  const term = query.trim().toLowerCase()
  const filtering = !!term || !!filter || custom

  function update(target: Target, changes: Partial<Access>) {
    const access = getAccess(policy, target.id)
    const current = !target.ready || access?.identity === target.identity ? access : undefined
    // A reinstalled app starts disabled. Never silently copy automatic permissions to it.
    const next = { enabled: false, identity: target.identity, rules: {}, ...current, ...changes }
    change({ ...policy, targets: { ...policy.targets, [target.id]: next } })
  }
  function editRule(target: Target, row: Row, mode: string) {
    const access = getAccess(policy, target.id)
    const rules = { ...access?.rules, [row.name]: { mode: mode as Mode, definition: row.definition } }
    if (mode === 'inherit') delete rules[row.name]
    update(target, { rules })
  }

  return <div className="space-y-3">
    <div className="sticky top-0 z-10 flex flex-wrap items-center gap-3 bg-paper py-2">
      <label className="flex flex-1 items-center gap-3 whitespace-nowrap">По умолчанию
        <select className="min-w-32!" disabled={busy} value={policy.default} onChange={e => change({ ...policy, default: e.target.value as Policy['default'] })}>
          <option value="ask">Спрашивать</option><option value="run">Разрешить</option>
        </select>
      </label>
      <IconButton title="Обновить каталог" onClick={refresh}><RotateCw /></IconButton>
      {draft && <Button variant="ghost" size="sm" disabled={busy} onClick={() => setDraft(undefined)}>Сбросить</Button>}
      <Button disabled={!draft || busy || revision !== current.revision} onClick={() => run(async () => {
        const result = await api<{ revision: string }>('mcp', 'PUT', draft)
        remember({ policy, revision: result.revision, previous: catalog.revision })
        setDraft(undefined)
        toast.success('Правила MCP сохранены')
      })}><Save />Сохранить</Button>
    </div>
    {draft && revision !== current.revision && <p role="alert" className="text-sm text-caution">Правила изменились в другом окне. Сбросьте правки, чтобы загрузить текущие настройки.</p>}
    <p className="text-muted">Включите нужные приложения в списке ниже. Правила общие для всех чатов и профилей и действуют со следующего запуска.</p>
    <div className="flex flex-wrap items-center gap-2">
      <label className="flex flex-1 items-center gap-2 whitespace-nowrap">Доступность для
        <select className="min-w-28!" value={provider} onChange={e => preview(Number(e.target.value))}>
          {catalog.providers.length ? catalog.providers.map((p, i) => <option key={i} value={i}>{p.name}</option>) : <option>Нет данных</option>}
        </select>
      </label>
      <span className="font-medium">Включено {all.length - disabled} из {all.length}</span>
    </div>
    {incomplete && <p className="text-xs text-caution">Данные неполные. Счётчики учитывают только загруженные инструменты и доступные возможности провайдера.</p>}
    <div className="flex flex-wrap gap-1">
      {modes.map(mode => {
        const Icon = icons[mode]
        return <Button key={mode} variant="ghost" size="sm" aria-pressed={mode === filter}
          className={mode === filter ? 'bg-selected text-ink' : ''} onClick={() => setFilter(filter === mode ? undefined : mode)}>
          <Icon />{labels[mode]} {all.filter(row => row.effective === mode).length}
        </Button>
      })}
    </div>
    <div className="flex flex-wrap items-center gap-3">
      <input type="search" aria-label="Поиск инструментов" className="min-w-36! flex-1" value={query} onChange={e => search(e.target.value)}
        placeholder="Приложение, раздел или инструмент" />
      <label className="flex items-center gap-2"><input type="checkbox" checked={custom} onChange={e => onlyCustom(e.target.checked)} />Только свои правила</label>
    </div>
    <fieldset disabled={busy} className="min-w-0 divide-y border-y">
      {sources.map(({ target, access, status, items }) => {
        const visible = items.filter(row =>
          (!filter || filter === row.effective) && (!custom || row.rule) &&
          (!term || [target.name, target.id, row.name, row.group, row.description].join(' ').toLowerCase().includes(term)))
        if (filtering && !visible.length) return null
        const groups = new Map<string, Row[]>()
        for (const row of visible) groups.set(row.group, [...(groups.get(row.group) ?? []), row])
        const replaced = access && access.identity !== target.identity && target.ready
        const enabled = !!access?.enabled && !replaced
        return <Group key={target.id + '-' + filtering} title={target.name} items={target.tools && items} expanded={filtering}>
          <div className="ml-1 space-y-1 pb-2 sm:ml-5">
            <div className="flex flex-wrap items-center gap-2 py-1 text-xs">
              <label className="flex items-center gap-1.5">
                <input type="checkbox" aria-label={'Использовать ' + target.name} checked={enabled}
                  disabled={!enabled && (!target.offered || !target.ready || !target.tools)}
                  onChange={e => update(target, { enabled: e.target.checked })} />
                Использовать в Harness
              </label>
              {status && <span className="text-caution">{status}</span>}
              {!target.offered && target.ready && <AccessRequest target={target} directory={catalog.directory} refresh={refresh} />}
            </div>
            {replaced && <p className="text-xs text-caution">Установка изменилась. При повторном включении старые исключения будут сброшены.</p>}
            {[...groups].map(([group, entries]) => <Group key={group} title={group} items={items.filter(row => row.group === group)} expanded={filtering}>
              <div className="space-y-1 pl-1 sm:pl-5">
                {entries.map(item => <div key={item.name} className="flex flex-wrap items-center gap-2 py-1 text-xs">
                  <div className="min-w-28 flex-1 wrap-anywhere">
                    <ToolName item={item} />
                    {item.blocked ? <p className="text-caution">{item.blocked}</p> :
                      item.denied ? <p className="text-caution">Отключено в Core</p> :
                      item.stale && <p className="text-caution">Описание изменилось. Нужна повторная проверка.</p>}
                  </div>
                  {item.denied && target.offered && !item.blocked ?
                    <AccessRequest target={target} tool={item.name} directory={catalog.directory} refresh={refresh} /> :
                    <select className="w-40! px-2! py-1! text-xs!" aria-label={'Доступ · ' + item.name}
                      disabled={!target.ready || !!replaced || !target.offered || !!item.blocked}
                      value={item.stale ? 'stale' : item.rule?.mode ?? 'inherit'} onChange={e => editRule(target, item, e.target.value)}>
                      {item.stale && <option value="stale" disabled>Нужна проверка</option>}
                      <option value="inherit">По умолчанию</option><option value="ask">Спрашивать</option>
                      <option value="run">Разрешить</option><option value="disabled">Отключить</option>
                    </select>}
                </div>)}
              </div>
            </Group>)}
          </div>
        </Group>
      })}
      <p className="hidden p-4 text-center text-muted only:block">Нет подходящих инструментов.</p>
    </fieldset>
  </div>
}

export function McpSettings() {
  const catalog = useData<Catalog>('mcp')
  return <div className="preferences-wide">
    {catalog.error && <Retry error={catalog.error} refresh={catalog.refresh} />}
    {catalog.data ? <Editor catalog={catalog.data} refresh={catalog.refresh} /> : !catalog.error && <Loading />}
  </div>
}
