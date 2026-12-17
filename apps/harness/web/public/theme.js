// The shell can post on iframe load before React mounts. Resolve the launch
// parameters and start listening before the first paint, including at sign-in.
(() => {
  const media = window.matchMedia('(prefers-color-scheme: dark)')
  const embedded = window.parent !== window.self
  const listeners = new Set()
  const resolvedKey = 'hosty.theme.resolved'
  const preferenceKey = 'hosty.theme.preference'
  const ownKey = 'harness:theme'
  const isTheme = value => value === 'light' || value === 'dark'
  const isPreference = value => value === 'system' || isTheme(value)
  const read = key => {
    try { return sessionStorage.getItem(key) } catch { return null }
  }
  const write = (key, value) => {
    try {
      if (value === null) sessionStorage.removeItem(key)
      else sessionStorage.setItem(key, value)
    } catch { /* Embedded storage can be disabled. */ }
  }

  let state
  function apply(preference, declared) {
    // Inside a frame the shell's resolved system colour wins, even when the
    // local media query disagrees. Standalone documents track the OS directly.
    const managed = embedded && !!declared
    const theme = managed ? declared : preference === 'system' ? (media.matches ? 'dark' : 'light') : preference
    const root = document.documentElement
    root.classList.toggle('dark', theme === 'dark')
    root.style.colorScheme = theme
    root.dataset.hostyTheme = theme
    root.dataset.hostyThemePreference = preference
    write(resolvedKey, declared ? theme : null)
    write(preferenceKey, declared ? preference : null)
    state = { theme, preference, managed }
    listeners.forEach(notify => notify())
  }
  function declare(theme, preference) {
    apply(isPreference(preference) ? preference : theme, theme)
  }

  const url = new URL(location.href)
  const params = url.searchParams
  const launch = params.get('hosty_theme')
  const stored = read(resolvedKey)
  const own = read(ownKey)
  if (isTheme(launch)) declare(launch, params.get('hosty_theme_preference'))
  else if (isTheme(stored)) declare(stored, read(preferenceKey))
  else apply(!embedded && isPreference(own) ? own : 'system')
  if (params.has('hosty_theme') || params.has('hosty_theme_preference')) {
    params.delete('hosty_theme')
    params.delete('hosty_theme_preference')
    history.replaceState(history.state, '', url)
  }

  window.addEventListener('message', ({ source, data }) => {
    if (embedded && source === window.parent && data?.type === 'hosty:shell-theme' && isTheme(data.theme))
      declare(data.theme, data.preference)
  })
  media.addEventListener('change', () => {
    if (!state.managed && state.preference === 'system') apply('system', isTheme(read(resolvedKey)) ? state.theme : null)
  })
  window.harnessTheme = {
    getSnapshot: () => state,
    subscribe(notify) {
      listeners.add(notify)
      return () => listeners.delete(notify)
    },
    select(preference) {
      if (state.managed || !isPreference(preference)) return
      write(ownKey, preference)
      apply(preference)
    },
  }
})()
