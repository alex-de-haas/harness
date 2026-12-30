import { useEffect, useState } from 'react'
import { AppWindow, Check, ChevronRight, CircleCheck, CircleHelp, CircleX, ExternalLink, RotateCcw, RotateCw, Search, Sparkles } from 'lucide-react'
import { Popover } from 'radix-ui'
import { toast } from 'sonner'
import { api } from './api'
import { useAction } from './data'
import { useMcpCatalog, isLocalWorkflow, profileWorkflow, type Access, type Catalog, type Mode, type Target, type Tool } from './McpCatalog'
import { Checkbox, Input, Select } from './controls'
import { Badge, Button, IconButton, Loading, Retry, cn } from './ui'

type Status = Mode | 'new'
type Row = Tool & { uid: string; mode: Mode; targetId: string; key: string }
const modes = ['run', 'ask', 'disabled', 'new'] as const
const labels = { run: 'Разрешено', ask: 'Спрашивать', disabled: 'Отключено', new: 'Новые' }
const icons = { run: CircleCheck, ask: CircleHelp, disabled: CircleX, new: Sparkles }
const colors = { run: 'text-active', ask: 'text-caution', disabled: 'text-danger', new: 'text-link' }

function matches(tool: Row, status: Status) {
  return status === 'new' ? tool.isNew : tool.mode === status
}

function Counts({ items }: { items: Row[] }) {
  return <span className="mcp-tally">
    {modes.map(mode => {
      const Icon = icons[mode]
      const count = items.filter(t => matches(t, mode)).length
      return <span key={mode} className={count ? colors[mode] : 'text-muted opacity-60'} title={labels[mode]}>
        <Icon /><span className="sr-only">{labels[mode]} </span>{count}
      </span>
    })}
  </span>
}

function ToolName({ item }: { item: Tool }) {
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

function Group({ title, items, children, expanded, warning }: {
  title: string; items?: Row[]; children: React.ReactNode; expanded: boolean; warning?: string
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
    {warning && <p className="px-2 pb-2 text-xs text-caution">{warning}</p>}
    {open && children}
  </section>
}

const grantOptions = [
  { value: 'run', label: 'Разрешить' },
  { value: 'ask', label: 'Спрашивать' },
] as const
const accessOptions = [...grantOptions, { value: 'disabled', label: 'Отключить' }] as const
const newToolOptions = [
  { value: 'new', label: 'Отключено' },
  ...grantOptions,
  { value: 'disabled', label: 'Оставить отключённым' },
] as const

// Local workflows share one policy revision. Save both sets of edits together.
function Workflows({ catalog, targets, refresh }: { catalog: Catalog; targets: Target[]; refresh: () => void }) {
  const { busy, run } = useAction()
  const [draft, setDraft] = useState<Record<string, Access>>({})
  return <fieldset disabled={busy} className="min-w-0 space-y-4">
    {targets.map(target => {
      const profiles = target.id === profileWorkflow
      const existing = catalog.policy.targets[target.id]
      const replaced = existing && existing.identity !== target.identity
      const access: Access = draft[target.id] ?? (existing && !replaced ? existing :
        { identity: target.identity, enabled: false, rules: {} })
      const fallback = profiles ? 'ask' : catalog.policy.default
      const rules = Object.fromEntries((target.tools ?? []).map(tool => {
        const rule = access.rules[tool.name]
        const mode = replaced && !rule ? existing.rules[tool.name]?.mode === 'disabled' ? 'disabled' : 'ask'
          : rule?.mode === 'run' && tool.definition !== rule.definition ? 'ask' : rule?.mode ?? fallback
        return [tool.name, { mode, definition: tool.definition }]
      }))
      function change(next: Access) {
        setDraft(previous => ({ ...previous, [target.id]: next }))
      }
      return <div key={target.id}>
        <label className="flex items-center gap-2 font-medium">
          <Checkbox checked={access.enabled} onCheckedChange={checked => change({ ...access, rules, enabled: checked === true })} />
          {profiles ? 'Разрешить управление профилями через MCP' : 'Разрешить делегирование'}
        </label>
        <small className="mt-1">{profiles
          ? 'Новые профили доступны только вам. Редактирование и запуск разрешаются отдельно в настройках каждого профиля.'
          : 'Доступ к другим профилям настраивается отдельно в Harness.'}</small>
        {replaced && <small className="text-caution">Установка изменилась. Проверьте доступ перед включением.</small>}
        {access.enabled && (target.tools ?? []).map(item => <div key={item.name} className="mcp-tool">
          <ToolName item={item} />
          <Select aria-label={'Доступ · ' + item.name} value={rules[item.name].mode} options={accessOptions}
            onValueChange={mode => change({
              ...access, rules: { ...rules, [item.name]: { mode, definition: item.definition } },
            })} />
        </div>)}
      </div>
    })}
    {!!Object.keys(draft).length && <Button size="sm" variant="outline" onClick={() => run(async () => {
      await api('mcp', 'PUT', { revision: catalog.revision, policy: {
        ...catalog.policy, targets: { ...catalog.policy.targets, ...draft },
      } })
      refresh()
      toast.success('Настройки инструментов сохранены в Harness')
    })}>Сохранить в Harness</Button>}
  </fieldset>
}

function rows(target: Target): Row[] {
  // Run limits affect dispatch only. The user must still be able to reduce the grant.
  if (!target.ready) return []
  return (target.tools ?? []).map(item => ({
    ...item, targetId: target.id, key: target.key, mode: item.mode ?? 'disabled',
    uid: JSON.stringify([target.id, target.key, target.identity, item.name, item.definition, item.mode, item.isNew]),
  }))
}

function Editor({ catalog, showNew }: { catalog: Catalog; showNew: boolean }) {
  const { pending, busy, submit, refresh, loading, error } = useMcpCatalog()!
  const [draft, edit] = useState(new Map<string, Mode>())
  const [query, search] = useState('')
  const [filter, setFilter] = useState<Status | undefined>(showNew ? 'new' : undefined)
  const term = query.trim().toLowerCase()
  const filtering = !!term || !!filter
  const local = catalog.targets.filter(isLocalWorkflow)
  const sources = catalog.targets.filter(t => !isLocalWorkflow(t)).map(target => {
    const items = rows(target)
    const visible = items.filter(row =>
      (!filter || matches(row, filter)) &&
      (!term || [target.name, target.id, target.key, row.name, row.group, row.description].join(' ').toLowerCase().includes(term)))
    return { target, items, visible }
  })
  const all = sources.flatMap(source => source.items)
  const shown = sources.flatMap(source => source.visible)
  const active = all.filter(t => t.mode !== 'disabled').length
  const incomplete = sources.some(s => !s.target.ready || !s.target.tools)
  const changes = all.filter(t => draft.has(t.uid)).map(t => ({
    targetId: t.targetId, key: t.key, name: t.name, digest: t.definition, mode: draft.get(t.uid)!,
  }))
  const stale = draft.size !== changes.length
  const locked = busy || !!pending || !!error

  function stage(items: Row[], mode: Status) {
    const next = new Map(draft)
    for (const item of items) {
      if (mode === 'new' || (!item.isNew && item.mode === mode)) next.delete(item.uid)
      else next.set(item.uid, mode)
    }
    edit(next)
  }

  return <div className="mcp-editor flex flex-col gap-4">
    <div className="pref-heading sticky top-0 z-10 -mt-2.5 bg-paper py-2.5">
      <div className="min-w-0 grow">
        <h2>Инструменты MCP</h2>
        <small aria-live="polite">Включено {active} из {all.length}</small>
      </div>
      <IconButton title="Обновить каталог" disabled={loading || busy} onClick={() => refresh()}>
        <RotateCw className={loading ? 'motion-safe:animate-spin' : ''} />
      </IconButton>
      {!!draft.size && <IconButton title="Сбросить" disabled={busy} onClick={() => edit(new Map())}><RotateCcw /></IconButton>}
      <Button disabled={locked || loading || stale || !changes.length || changes.length > 5000}
        onClick={() => submit(changes, () => edit(new Map()))}><Check />Сохранить{draft.size ? ' · ' + draft.size : ''}</Button>
    </div>
    {pending ? <div role="status" className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-soft p-3 text-sm">
      Ожидается подтверждение
      <a className="flex items-center gap-1 text-link hover:underline" href={pending.approvalUrl} target="_blank" rel="noopener noreferrer">
        Открыть Core <ExternalLink />
      </a>
    </div> : <small>Новые инструменты отключены. Изменения вступят в силу после подтверждения в Core.</small>}
    {stale && <p role="alert" className="text-sm text-caution">Каталог изменился. Сбросьте правки и выберите инструменты заново.</p>}
    {changes.length > 5000 && <p role="alert" className="text-sm text-caution">За один раз можно изменить доступ к 5 000 инструментов. Уточните фильтр.</p>}
    {incomplete && <p className="text-xs text-caution">Данные неполные. Счётчики учитывают только загруженные инструменты.</p>}
    <div className="mcp-status" role="group" aria-label="Фильтр по доступу">
      <button aria-pressed={!filter} onClick={() => setFilter(undefined)}>Все {all.length}</button>
      {modes.map(mode => {
        const Icon = icons[mode]
        return <button key={mode} aria-pressed={mode === filter} onClick={() => setFilter(filter === mode ? undefined : mode)}>
          <Icon className={colors[mode]} />{labels[mode]} {all.filter(row => matches(row, mode)).length}
        </button>
      })}
    </div>
    <div className="flex flex-wrap items-center gap-3 text-[13px] text-nav">
      <label className="relative min-w-0 grow basis-55">
        <Search className="absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
        <Input type="search" aria-label="Поиск инструментов" className="bg-paper! pl-9! text-[13px]!" value={query} onChange={e => search(e.target.value)}
          placeholder="Приложение, раздел или инструмент" />
      </label>
      <Select aria-label="Доступ для найденных инструментов" className="w-auto max-w-full" value="" disabled={locked || !shown.length}
        placeholder={(filtering ? 'Для найденных' : 'Для всех') + ' · ' + shown.length}
        onValueChange={mode => stage(shown, mode)} options={accessOptions} />
    </div>
    <div className="mcp-tree min-w-0 divide-y border-y">
      {sources.map(({ target, items, visible }) => {
        if (filtering && !visible.length) return null
        const groups = new Map<string, Row[]>()
        for (const row of visible) {
          const entries = groups.get(row.group)
          if (entries) entries.push(row)
          else groups.set(row.group, [row])
        }
        const loaded = target.ready && !!target.tools
        const title = target.key && target.key !== 'default' ? target.name + ' · ' + target.key : target.name
        return <Group key={JSON.stringify([target.id, target.key, filtering])} title={title}
          items={loaded ? items : undefined} expanded={filtering} warning={target.limit}>
          <div className="mcp-section space-y-1 pb-2">
            {!loaded && <p className="text-xs text-caution">Не удалось загрузить каталог</p>}
            {[...groups].map(([group, entries]) => <Group key={group} title={group} items={items.filter(row => row.group === group)} expanded={filtering}>
              {entries.map(item => <div key={item.name} className={cn('mcp-tool', draft.has(item.uid) && 'rounded-md bg-soft')}>
                <div className="min-w-0 wrap-anywhere">
                  <ToolName item={item} />
                  {item.isNew && <Badge className="ml-1.5" variant="warning">Новый</Badge>}
                </div>
                <Select aria-label={'Доступ · ' + item.name} disabled={locked}
                  value={draft.get(item.uid) ?? (item.isNew ? 'new' : item.mode)}
                  onValueChange={mode => stage([item], mode)} options={item.isNew ? newToolOptions : accessOptions} />
              </div>)}
            </Group>)}
          </div>
        </Group>
      })}
      <div className="hidden p-4 text-center text-muted only:block">
        <p>Нет подходящих инструментов.</p>
        {filtering && <Button variant="ghost" className="mt-1 text-active"
          onClick={() => { search(''); setFilter(undefined) }}>Сбросить фильтры</Button>}
      </div>
    </div>
    {!!local.length && <Workflows key={JSON.stringify([catalog.revision, local.map(t => t.identity)])}
      catalog={catalog} targets={local} refresh={() => refresh(true)} />}
  </div>
}

export function McpSettings({ showNew = false }: { showNew?: boolean }) {
  const { data, error, refresh } = useMcpCatalog()!
  useEffect(() => { void refresh() }, [refresh])
  return <div>
    {error && <Retry error={error} refresh={() => refresh()} />}
    {data ? <Editor catalog={data} showNew={showNew} /> : !error && <Loading />}
  </div>
}
