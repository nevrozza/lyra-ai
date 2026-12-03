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
