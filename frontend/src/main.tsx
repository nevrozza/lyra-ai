// Retire any service worker left by the former Compute PWA.
if(!import.meta.env.DEV && 'serviceWorker' in navigator){
  void navigator.serviceWorker.getRegistrations().then(registrations=>Promise.all(registrations.filter(r=>r.active?.scriptURL===location.origin+'/service-worker.js'||r.waiting?.scriptURL===location.origin+'/service-worker.js').map(r=>r.unregister()))).catch(()=>{});
}
import { createRoot } from 'react-dom/client';
import { QueryClientProvider } from '@tanstack/react-query';
import { queries } from './state/query';
import { App } from './App';
import '../../web/app.css';
import './dashboard.css';
import './compute.css';

createRoot(document.getElementById('root')!).render(
  <QueryClientProvider client={queries}><App /></QueryClientProvider>
);
