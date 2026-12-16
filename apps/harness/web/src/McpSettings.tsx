import { useEffect, useState } from 'react'
import { AppWindow, Check, ChevronRight, CircleCheck, CircleHelp, CircleX, ExternalLink, LockKeyhole, RotateCcw, RotateCw, Search } from 'lucide-react'
import { Popover } from 'radix-ui'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { Button, IconButton, Loading, Retry, cn } from './ui'

type Mode = 'run' | 'ask' | 'disabled'
type Rule = { mode: Mode; definition: string }
type Access = { enabled: boolean; identity: string; rules: Record<string, Rule> }
type Policy = { default: 'run' | 'ask'; targets: Record<string, Access> }
type Settings = { policy: Policy; revision: string }
type Tool = { name: string; description?: string; definition: string; group: string; blocked?: string }
type Target = {
  id: string; name: string; offered: boolean; identity: string; denied: string[]; ready: boolean; tools?: Tool[]; permissionsUnknown?: boolean; limit?: string
}
type Catalog = Settings & { directory: string; targets: Target[] }
type Status = Mode | 'unavailable'
type Row = Tool & { effective: Status; rule?: Rule; stale: boolean; denied: boolean }
const workflow = 'harness:delegation'
const modes = ['run', 'ask', 'disabled', 'unavailable'] as const
const labels = { run: 'Разрешено', ask: 'Спрашивать', disabled: 'Отключено', unavailable: 'Недоступно' }
const icons = { run: CircleCheck, ask: CircleHelp, disabled: CircleX, unavailable: LockKeyhole }
const colors = { run: 'text-active', ask: 'text-caution', disabled: 'text-danger', unavailable: 'text-muted' }

function rows(target: Target, access: Access | undefined, fallback: Mode, enabled: boolean): Row[] {
  const available = target.ready && target.offered && !target.limit
  return (target.tools ?? []).map(tool => {
    const rule = access && Object.hasOwn(access.rules, tool.name) ? access.rules[tool.name] : undefined
    const stale = rule?.mode === 'run' && rule.definition !== tool.definition
    const denied = target.denied.includes(tool.name)
    const effective = !available || denied || tool.blocked ? 'unavailable' :
      !enabled ? 'disabled' : stale ? 'ask' : rule?.mode ?? fallback
    return { ...tool, rule, stale, denied, effective }
  })
}

function Counts({ items }: { items: Row[] }) {
  return <span className="mcp-tally">
    {modes.map(mode => {
      const Icon = icons[mode]
      const count = items.filter(t => t.effective === mode).length
      return <span key={mode} className={cn(count ? colors[mode] : 'text-muted opacity-60')} title={labels[mode]}>
        <Icon /><span className="sr-only">{labels[mode]} </span>{count}
      </span>
    })}
  </span>
}

function ToolName({ item }: { item: Row }) {
  const [open, show] = useState(false)
  if (!item.description) return <code>{item.name}</code>
  return <Popover.Root open={open} onOpenChange={show} modal={false}>
    <Popover.Anchor asChild>
      <button type="button" className="max-w-full cursor-help text-left font-mono underline decoration-muted/70 decoration-dotted underline-offset-4 hover:text-active"
        aria-label={item.name} aria-expanded={open} onFocus={() => show(true)} onBlur={() => show(false)}
        onMouseEnter={() => show(true)} onMouseLeave={() => show(false)} onClick={() => show(true)}>{item.name}</button>
    </Popover.Anchor>
    <Popover.Portal>
      <Popover.Content side="top" sideOffset={6} collisionPadding={14} onOpenAutoFocus={e => e.preventDefault()}
        onCloseAutoFocus={e => e.preventDefault()} className="z-50 max-h-56 w-[min(84vw,330px)] overflow-auto rounded-lg bg-ink px-3 py-2 text-[13px] leading-5 wrap-anywhere text-paper shadow-lg">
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
      className="mcp-folder hover:bg-soft">
      <ChevronRight className={cn('size-3.5 text-muted', open && 'rotate-90')} />
      <AppWindow className="mcp-app text-muted" />
      <span className="min-w-0 wrap-anywhere">{title}</span>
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

function targetStatus(target: Target) {
  if (!target.ready) return 'Приложение недоступно'
  if (!target.offered) return 'Нужен доступ в Core'
  if (target.limit) return target.limit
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
  const [filter, setFilter] = useState<Status>()
  const { busy, run } = useAction()
  const current = saved?.previous === catalog.revision ? saved : catalog
  const { policy, revision } = draft ?? current
  const change = (next: Policy) => setDraft({ policy: next, revision })
  const sources = catalog.targets.map(target => {
    const access = getAccess(policy, target.id)
    const replaced = !!access && target.ready && access.identity !== target.identity
    const enabled = !replaced && (access?.enabled ?? target.id !== workflow)
    return { target, replaced, enabled, status: targetStatus(target), items: rows(target, access, policy.default, enabled) }
  })
  const all = sources.flatMap(source => source.items)
  const active = all.filter(t => t.effective === 'run' || t.effective === 'ask').length
  const incomplete = sources.some(s => !s.target.tools || s.target.permissionsUnknown)
  const term = query.trim().toLowerCase()
  const filtering = !!term || !!filter || custom

  function update(target: Target, changes: Partial<Access>) {
    const access = getAccess(policy, target.id)
    // Keep explicit restrictions across a reinstall, even with an automatic default.
    const rules = { ...access?.rules }
    if (access && access.identity !== target.identity) {
      for (const [name, rule] of Object.entries(rules)) {
        if (rule.mode === 'run') rules[name] = { ...rule, mode: 'ask' }
      }
    }
    const next = { enabled: access?.enabled ?? target.id !== workflow, identity: target.identity, rules, ...changes }
    change({ ...policy, targets: { ...policy.targets, [target.id]: next } })
  }
  function editRule(target: Target, row: Row, mode: string) {
    const access = getAccess(policy, target.id)
    const rules = { ...access?.rules, [row.name]: { mode: mode as Mode, definition: row.definition } }
    if (mode === 'inherit') delete rules[row.name]
    update(target, { rules })
  }

  return <div className="mcp-editor flex flex-col gap-4">
    <div className="pref-heading sticky top-0 z-10 -mt-2.5 bg-paper py-2.5">
      <div className="min-w-0 grow">
        <h2>Инструменты MCP</h2>
        <small aria-live="polite">Включено {active} из {all.length}</small>
      </div>
      <IconButton title="Обновить каталог" onClick={refresh}><RotateCw /></IconButton>
      {draft && <IconButton title="Сбросить" disabled={busy} onClick={() => setDraft(undefined)}><RotateCcw /></IconButton>}
      <Button disabled={!draft || busy || revision !== current.revision} onClick={() => run(async () => {
        const result = await api<{ revision: string }>('mcp', 'PUT', draft)
        remember({ policy, revision: result.revision, previous: catalog.revision })
        setDraft(undefined)
        refresh()
        toast.success('Правила MCP сохранены')
      })}><Check />Сохранить</Button>
    </div>
    {draft && revision !== current.revision && <p role="alert" className="text-sm text-caution">Правила изменились в другом окне. Сбросьте правки, чтобы загрузить текущие настройки.</p>}
    <div className="mcp-default -mt-1.5 flex flex-col gap-3 border-y py-3.5">
      <label>
        <span>Доступ по умолчанию<small>Общее правило для всех агентов. Действует со следующего запуска, если для инструмента не задано своё правило.</small></span>
        <select aria-label="По умолчанию" disabled={busy} value={policy.default}
          onChange={e => change({ ...policy, default: e.target.value as Policy['default'] })}>
          <option value="ask">Спрашивать</option><option value="run">Разрешить</option>
        </select>
      </label>
    </div>
    {incomplete && <p className="text-xs text-caution">Данные неполные. Счётчики учитывают только загруженные инструменты с учётом известных прав в Core.</p>}
    <div className="mcp-status" role="group" aria-label="Фильтр по доступу">
      <button aria-pressed={!filter} onClick={() => setFilter(undefined)}>Все {all.length}</button>
      {modes.map(mode => {
        const Icon = icons[mode]
        return <button key={mode} aria-pressed={mode === filter} onClick={() => setFilter(filter === mode ? undefined : mode)}>
          <Icon className={colors[mode]} />{labels[mode]} {all.filter(row => row.effective === mode).length}
        </button>
      })}
    </div>
    <div className="flex flex-wrap items-center gap-3 text-[13px] text-nav">
      <label className="relative min-w-0 grow basis-65">
        <Search className="absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
        <input type="search" aria-label="Поиск инструментов" className="bg-paper! pl-9! text-[13px]!" value={query} onChange={e => search(e.target.value)}
          placeholder="Поиск по названию или описанию" />
      </label>
      <label className="flex items-center gap-2"><input type="checkbox" checked={custom} onChange={e => onlyCustom(e.target.checked)} />Только свои правила</label>
    </div>
    <fieldset disabled={busy} className="mcp-tree min-w-0 divide-y border-y">
      {sources.map(({ target, replaced, enabled, status, items }) => {
        const visible = items.filter(row =>
          (!filter || filter === row.effective) && (!custom || row.rule) &&
          (!term || [target.name, target.id, row.name, row.group, row.description].join(' ').toLowerCase().includes(term)))
        if (filtering && !visible.length) return null
        const groups = new Map<string, Row[]>()
        for (const row of visible) groups.set(row.group, [...(groups.get(row.group) ?? []), row])
        const delegation = target.id === workflow
        return <Group key={target.id + '-' + filtering} title={target.name} items={target.tools && items} expanded={filtering}>
          <div className="mcp-section space-y-1 pb-2">
            {(delegation || status || !enabled) && <div className="flex flex-wrap items-center gap-2 py-1 text-xs">
              {status && <span className="text-caution">{status}</span>}
              {!target.offered && target.ready && <AccessRequest target={target} directory={catalog.directory} refresh={refresh} />}
              {replaced && <span className="text-caution">Установка изменилась. Для ранее разрешённых вручную инструментов потребуется подтверждение.</span>}
              {delegation && <label className="flex items-center gap-1.5">
                <input type="checkbox" checked={enabled}
                  onChange={e => update(target, { enabled: e.target.checked })} />
                Разрешить делегирование
              </label>}
              {!delegation && !enabled && !status && <>
                {!replaced && <span className="text-muted">Источник отключён в прежней версии Harness.</span>}
                <Button size="sm" variant="outline" onClick={() => update(target, { enabled: true })}>Применить общие правила</Button>
              </>}
            </div>}
            {[...groups].map(([group, entries]) => <Group key={group} title={group} items={items.filter(row => row.group === group)} expanded={filtering}>
              <div>
                {entries.map(item => <div key={item.name} className="mcp-tool">
                  <div className="min-w-0 wrap-anywhere">
                    <ToolName item={item} />
                    {item.blocked ? <p className="text-caution">{item.blocked}</p> :
                      item.denied ? <p className="text-caution">Отключено в Core</p> :
                      item.stale && <p className="text-caution">Описание изменилось. Нужна повторная проверка.</p>}
                  </div>
                  {item.denied && target.offered && !item.blocked && target.ready ?
                    <AccessRequest target={target} tool={item.name} directory={catalog.directory} refresh={refresh} /> :
                    !item.blocked && target.offered && target.ready && <select aria-label={'Доступ · ' + item.name}
                      disabled={!enabled}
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
      <div className="hidden p-4 text-center text-muted only:block">
        <p>Нет подходящих инструментов.</p>
        {filtering && <Button variant="ghost" className="mt-1 text-active"
          onClick={() => { search(''); onlyCustom(false); setFilter(undefined) }}>Сбросить фильтры</Button>}
      </div>
    </fieldset>
    <small>«Отключено» показывает запреты в Harness. В разделе «Недоступно» указаны причины, по которым инструмент нельзя использовать.</small>
  </div>
}

export function McpSettings() {
  const catalog = useData<Catalog>('mcp')
  // Core may open in a separate window without hiding the settings document.
  const refresh = catalog.refresh
  useEffect(() => {
    window.addEventListener('focus', refresh)
    return () => window.removeEventListener('focus', refresh)
  }, [refresh])
  return <div>
    {catalog.error && <Retry error={catalog.error} refresh={catalog.refresh} />}
    {catalog.data ? <Editor catalog={catalog.data} refresh={catalog.refresh} /> : !catalog.error && <Loading />}
  </div>
}
