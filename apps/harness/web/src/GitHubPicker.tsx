import { useState } from 'react'
import { LockKeyhole } from 'lucide-react'
import { useData } from './data'
import { Input, Select } from './controls'
import { Button, Loading, Retry } from './ui'

type Directory = {
  unavailable?: 'permission' | 'version'
  connections: { id: string; label: string; accountName: string }[]
  canList: boolean
}

type Page = {
  repositories: { fullName: string; visibility: string; defaultBranch: string }[]
  nextPage?: number
}

export function GitHubPicker({ busy, linked, choose }: {
  busy: boolean
  linked: string[]
  choose: (name: string, connection: string, account: string, branch?: string) => void
}) {
  const { data, error, refresh } = useData<Directory>('workspace-github')
  const [selected, select] = useState('')
  const [page, go] = useState(1)
  const [filter, search] = useState('')
  const accounts = data?.connections ?? []
  const account = accounts.find(c => c.id === selected) ?? (!selected && accounts.length === 1 ? accounts[0] : undefined)
  const listing = useData<Page>(account && data?.canList
    ? 'workspace-github/list?connection=' + encodeURIComponent(account.id) + '&page=' + page : null)
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  if (data.unavailable === 'version') return <p className="text-muted">Для подключения репозиториев обновите Core до версии 0.206.0 или новее.</p>
  if (data.unavailable) return <p className="text-caution">Для подключения репозиториев дайте Harness разрешение repositories.workspace.prepare.</p>
  if (!accounts.length) return <p className="text-muted">Подключите аккаунт GitHub в настройках источников Hosty.</p>

  const slug = filter.trim()
  const key = slug.toLowerCase()
  const exact = /^[\w-]+\/[\w.-]+$/.test(slug) && !/\/(\.|\.\.)$|\.git$/i.test(slug)
  const visible = listing.data?.repositories.filter(r => r.fullName.toLowerCase().includes(key)) ?? []
  const manual = exact && !visible.some(r => r.fullName.toLowerCase() === key)
  function pick(name: string, branch?: string) {
    if (!account || busy) return
    choose(name, account.id, account.accountName, branch)
    search('')
  }
  return <div className="space-y-2 py-1">
    <Select aria-label="Подключение GitHub" value={account?.id ?? ''} disabled={busy}
      onValueChange={id => { select(id); go(1); search('') }} placeholder="Выберите подключение GitHub"
      options={accounts.map(c => ({ value: c.id, label: c.label === c.accountName ? c.label : c.label + ' · ' + c.accountName }))} />
    {account && <>
      <Input aria-label="Репозиторий GitHub" placeholder="Владелец/репозиторий" value={filter}
        maxLength={256} autoComplete="off" spellCheck={false} disabled={busy}
        onKeyDown={event => { if (event.key === 'Enter') event.preventDefault() }}
        onChange={event => search(event.target.value)} />
      {manual && <Button className="max-w-full" size="sm" variant="outline" disabled={busy || linked.includes(key)}
        onClick={() => pick(slug)}><span className="truncate">{linked.includes(key) ? 'Уже выбран' : 'Выбрать'} {slug}</span></Button>}
      {!data.canList ? <p className="text-xs text-muted">Введите полное имя. Для просмотра списка требуется core.repositories.read.</p>
        : listing.error ? <Retry error={listing.error} refresh={listing.refresh} />
          : !listing.data ? <Loading /> : <>
            <div className="max-h-[25dvh] space-y-0.5 overflow-y-auto overscroll-contain">
              {visible.map(repo => {
                const linkedRepo = linked.includes(repo.fullName.toLowerCase())
                return <button type="button" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-soft disabled:text-muted"
                  key={repo.fullName} disabled={busy || linkedRepo} onClick={() => pick(repo.fullName, repo.defaultBranch)}>
                  <span className="min-w-0 flex-1 wrap-anywhere">{repo.fullName}</span>
                  {linkedRepo && <small>Выбран</small>}
                  {repo.visibility === 'private' && <LockKeyhole className="size-3.5 shrink-0" aria-label="Приватный" />}
                </button>
              })}
              {!visible.length && !manual && <p className="text-xs text-muted">На этой странице совпадений нет. Можно ввести полное имя.</p>}
            </div>
            {(page > 1 || listing.data.nextPage) && <div className="flex items-center justify-between gap-2 text-xs">
              <Button size="sm" variant="ghost" disabled={busy || page === 1} onClick={() => go(page - 1)}>Назад</Button>
              Страница {page}
              <Button size="sm" variant="ghost" disabled={busy || !listing.data.nextPage}
                onClick={() => go(listing.data!.nextPage!)}>Далее</Button>
            </div>}
          </>}
    </>}
  </div>
}
