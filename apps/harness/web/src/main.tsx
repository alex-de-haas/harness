import { createRoot } from 'react-dom/client'
import { Toaster } from 'sonner'
import { App } from './App'
import './styles.css'

createRoot(document.getElementById('root')!).render(<>
  <App />
  <Toaster position="top-center" closeButton />
</>)
