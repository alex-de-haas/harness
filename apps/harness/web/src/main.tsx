import { createRoot } from 'react-dom/client'
import { Toaster } from 'sonner'
import { App } from './App'
import { useTheme } from './Theme'
import './styles.css'

function Notifications() {
  const { theme } = useTheme()
  return <Toaster theme={theme} position="top-center" closeButton />
}

createRoot(document.getElementById('root')!).render(<>
  <App />
  <Notifications />
</>)
