import { get } from './ui.js';

function enableColumnResize(handle, grid, pane, property, unit, layout) {
  const styleOverrides = layout.dashboardLayout.style;
  const previousKey = `lyra.layout.${pane.id}.width`;
  const storageKey = unit === 'cqw' ? `lyra.layout.${pane.id}.dashboard-width` : previousKey;
  let previousPercent;
  let drag;
  try {
    const savedWidth = Number(localStorage.getItem(storageKey));
    if (savedWidth > 0 && savedWidth <= 100) {
      styleOverrides.setProperty(property, `${savedWidth}${unit}`);
    } else if (storageKey !== previousKey) {
      previousPercent = Number(localStorage.getItem(previousKey));
    }
  } catch {
    // The layout is still adjustable when browser storage is disabled.
  }

  function limits() {
    const style = getComputedStyle(grid);
    const gap = parseFloat(style.columnGap) || 0;
    const separateBenchmark = grid === layout.dashboardLayout && layout.benchmarkResizer.offsetWidth;
    const benchmarkSpace = separateBenchmark ? layout.benchmarkPanel.getBoundingClientRect().width + gap : 0;
    const min = parseFloat(style.getPropertyValue('--column-min')) + benchmarkSpace;
    const max = grid.getBoundingClientRect().width - parseFloat(style.getPropertyValue('--neighbor-min')) - gap;
    return { min, max: Math.max(min, max), referenceWidth: layout.dashboardLayout.getBoundingClientRect().width };
  }

  function resize(size, { min, max, referenceWidth }) {
    // Both separators use the same reference width, even though the benchmark is nested.
    const percent = 100 * Math.max(min, Math.min(size, max)) / referenceWidth;
    styleOverrides.setProperty(property, `${percent}${unit}`);
  }

  function save() {
    try {
      localStorage.setItem(storageKey, parseFloat(styleOverrides.getPropertyValue(property)));
    } catch {
      // Keep the current width for this session.
    }
  }

  handle.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 || !event.isPrimary) return;
    handle.focus({ preventScroll: true });
    handle.setPointerCapture(event.pointerId);
    drag = { id: event.pointerId, start: event.clientX, size: pane.getBoundingClientRect().width,
      range: limits(), previous: styleOverrides.getPropertyValue(property) };
    event.preventDefault();
  });
  handle.addEventListener('pointermove', (event) => {
    if (drag?.id === event.pointerId) resize(drag.size + drag.start - event.clientX, drag.range);
  });
  handle.addEventListener('pointerup', (event) => {
    if (drag?.id !== event.pointerId) return;
    if (event.clientX !== drag.start || styleOverrides.getPropertyValue(property) !== drag.previous) {
      resize(drag.size + drag.start - event.clientX, drag.range);
      save();
    }
    drag = undefined;
  });
  handle.addEventListener('lostpointercapture', (event) => {
    if (drag?.id !== event.pointerId) return;
    styleOverrides.setProperty(property, drag.previous);
    drag = undefined;
  });
  handle.addEventListener('keydown', (event) => {
    if (drag || !['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const range = limits();
    const size = pane.getBoundingClientRect().width;
    const target = {
      ArrowLeft: size + 24,
      ArrowRight: size - 24,
      Home: range.min,
      End: range.max,
    }[event.key];
    resize(target, range);
    save();
  });

  const observer = new ResizeObserver(() => {
    if (!handle.offsetWidth) return;
    const range = limits();
    if (previousPercent > 0 && previousPercent <= 100) {
      // Older clients saved the benchmark as a share of the model workspace.
      resize(grid.getBoundingClientRect().width * previousPercent / 100, range);
      previousPercent = undefined;
      save();
    }
    const width = Math.round(pane.getBoundingClientRect().width);
    handle.setAttribute('aria-valuemin', Math.round(range.min));
    handle.setAttribute('aria-valuemax', Math.round(range.max));
    handle.setAttribute('aria-valuenow', width);
  });
  observer.observe(grid);
  observer.observe(pane);
  if (grid === layout.dashboardLayout) observer.observe(layout.benchmarkPanel);
}

const dashboardViews = new Set(['projects', 'models', 'system', 'tools', 'overview']);

export function showDashboardView(view, { persist = true, scroll = true } = {}) {
  const shell = document.querySelector('.shell');
  const nav = get('dashboard-navigation');
  if (!shell || !nav) return;
  if (window.lyraDashboard && view !== 'projects') {
    if (dashboardViews.has(view)) {
      const params = new URLSearchParams({ view, client: window.lyraDashboard.device });
      location.assign('/?' + params);
      return;
    }
    view = 'projects';
  }
  if (!dashboardViews.has(view)) view = 'projects';
  const changed = shell.dataset.view !== view;
  shell.dataset.view = view;
  for (const button of nav.querySelectorAll('[data-view]')) {
    button.setAttribute('aria-pressed', String(button.dataset.view === view));
  }
  if (persist && !window.lyraDashboard) {
    try { localStorage.setItem('lyra.dashboard.view', view); } catch {}
  }
  if (changed && scroll) window.scrollTo({ top: 0, behavior: 'auto' });
}

function initNavigation() {
  const nav = get('dashboard-navigation');
  nav.hidden = false;
  const params = new URLSearchParams(location.search);
  const returnDevice = params.get('client');
  const returnToClient = /^[a-f0-9]{64}$/.test(returnDevice || '');
  let view = 'projects';
  try { view = localStorage.getItem('lyra.dashboard.view') || view; } catch {}
  if (dashboardViews.has(params.get('view'))) view = params.get('view');
  if (window.lyraDashboard) view = 'projects';
  if (location.hash === '#command-panel') view = 'projects';
  showDashboardView(view, { persist: false, scroll: false });
  nav.addEventListener('click', event => {
    const button = event.target.closest('button[data-view]');
    if (!button) return;
    const next = button.dataset.view;
    if (!window.lyraDashboard && returnToClient && next === 'projects') {
      location.assign('/client-dashboard?device=' + encodeURIComponent(returnDevice));
      return;
    }
    if (!window.lyraDashboard && returnToClient && dashboardViews.has(next)) {
      params.set('view', next);
      history.replaceState(null, '', '/?' + params);
    }
    showDashboardView(next);
  });
}

export function initLayout() {
  initNavigation();
  const dashboardLayout = get('dashboard-layout');
  const modelWorkspace = get('model-workspace');
  const benchmarkPanel = get('benchmark-panel');
  const benchmarkResizer = get('benchmark-resizer');
  const layout = { dashboardLayout, benchmarkPanel, benchmarkResizer };
  enableColumnResize(get('workspace-resizer'), dashboardLayout, modelWorkspace, '--workspace-width', '%', layout);
  enableColumnResize(benchmarkResizer, modelWorkspace, benchmarkPanel, '--benchmark-width', 'cqw', layout);
  const panels = [...document.querySelectorAll('[data-collapse]')];
  function setCollapsed(panel, button, collapsed, persist = true) {
    panel.dataset.collapsed = String(collapsed);
    button.setAttribute('aria-expanded', String(!collapsed));
    button.title = collapsed ? 'Развернуть панель' : 'Свернуть панель';
    button.setAttribute('aria-label', button.title);
    button.textContent = collapsed ? '▸' : '▾';
    if (persist) try { localStorage.setItem('lyra.panel.' + panel.dataset.collapse, String(collapsed)); } catch {}
  }
  for (const panel of panels) {
    const header = panel.querySelector('.panel-header');
    const body = panel.querySelector('.panel-body');
    body.id ||= 'panel-body-' + panel.dataset.collapse;
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'terminal-mode panel-collapse';
    button.setAttribute('aria-controls', body.id);
    header.append(button);
    let collapsed = false;
    try { collapsed = localStorage.getItem('lyra.panel.' + panel.dataset.collapse) === 'true'; } catch {}
    setCollapsed(panel, button, collapsed, false);
    button.addEventListener('click', () => setCollapsed(panel, button, panel.dataset.collapsed !== 'true'));
  }
  const benchmarkCollapse = get('benchmark-collapse');
  function setBenchmarkCollapsed(collapsed, persist = true) {
    benchmarkPanel.dataset.collapsed = String(collapsed);
    benchmarkCollapse.setAttribute('aria-expanded', String(!collapsed));
    const label = collapsed ? 'Развернуть бенчмарк' : 'Свернуть бенчмарк';
    benchmarkCollapse.setAttribute('aria-label', label);
    benchmarkCollapse.title = label;
    benchmarkCollapse.textContent = collapsed ? '▸' : '▾';
    if (persist) try { localStorage.setItem('lyra.panel.benchmark', String(collapsed)); } catch {}
  }
  let benchmarkCollapsed = false;
  try { benchmarkCollapsed = localStorage.getItem('lyra.panel.benchmark') === 'true'; } catch {}
  setBenchmarkCollapsed(benchmarkCollapsed, false);
  benchmarkCollapse.addEventListener('click', () => setBenchmarkCollapsed(benchmarkPanel.dataset.collapsed !== 'true'));
  get('layout-reset').addEventListener('click', () => {
    setBenchmarkCollapsed(false);
    for (const property of ['--workspace-width', '--benchmark-width']) dashboardLayout.style.removeProperty(property);
    try {
      for (const pane of [modelWorkspace, benchmarkPanel]) {
        for (const suffix of ['width', 'dashboard-width']) localStorage.removeItem(`lyra.layout.${pane.id}.${suffix}`);
      }
    } catch {}
    for (const panel of panels) setCollapsed(panel, panel.querySelector('.panel-collapse'), false);
    setSidebar(!mobile.matches);
  });
  const sidebar = get('project-sidebar');
  const toggle = get('project-sidebar-toggle');
  const mobile = matchMedia('(max-width: 720px)');
  function setSidebar(open) {
    sidebar.dataset.mobileOpen = String(open);
    toggle.setAttribute('aria-expanded', String(open));
  }
  setSidebar(!mobile.matches);
  mobile.addEventListener('change', () => setSidebar(!mobile.matches));
  toggle.addEventListener('click', () => setSidebar(sidebar.dataset.mobileOpen !== 'true'));
  get('project-sidebar').closest('.project-split').querySelector('.project-main').addEventListener('pointerdown', () => {
    if (mobile.matches) setSidebar(false);
  });
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && mobile.matches && sidebar.dataset.mobileOpen === 'true' && !document.querySelector('dialog[open], :popover-open')) {
      setSidebar(false);
      toggle.focus({ preventScroll: true });
    }
  });
  sidebar.addEventListener('click', event => {
    if (mobile.matches && event.target.closest('button[data-project-entry]:not(.project-entry-more):not(.project-entry-add):not(.project-tree-heading):not(.project-group-heading):not(.group-context-entry)')) {
      setSidebar(false);
      toggle.focus({ preventScroll: true });
    }
  });
  const dialog = get('benchmark-details-dialog');
  const tabs = [...get('benchmark-details-tabs').querySelectorAll('button')];
  function selectTab(key) {
    for (const tab of tabs) tab.setAttribute('aria-pressed', String(tab.dataset.benchmarkTab === key));
    for (const pane of dialog.querySelectorAll('[data-benchmark-pane]')) pane.hidden = pane.dataset.benchmarkPane !== key;
  }
  function selectSubtab(group, key) {
    for (const tab of group.querySelectorAll('[data-benchmark-subtab]')) tab.setAttribute('aria-pressed',String(tab.dataset.benchmarkSubtab===key));
    for (const pane of group.querySelectorAll('[data-benchmark-subpane]')) pane.hidden=pane.dataset.benchmarkSubpane!==key;
    if(key==='code')get('benchmark-code-mode').open=true;
    if(key==='long')get('benchmark-long-context').open=true;
    if(key==='scenarios')get('benchmark-agent-trials').open=true;
  }
  for (const tab of tabs) tab.addEventListener('click', () => selectTab(tab.dataset.benchmarkTab));
  for (const group of dialog.querySelectorAll('[data-benchmark-pane]')) {
    for (const tab of group.querySelectorAll('[data-benchmark-subtab]')) tab.addEventListener('click',()=>selectSubtab(group,tab.dataset.benchmarkSubtab));
    const first=group.querySelector('[data-benchmark-subtab]');
    if(first)selectSubtab(group,first.dataset.benchmarkSubtab);
  }
  get('benchmark-details-open').addEventListener('click', () => {
    selectTab('quick');
    get('benchmark-details-model').textContent = get('benchmark-model').textContent;
    dialog.showModal();
  });
  get('benchmark-details-close').addEventListener('click', () => dialog.close());
}
