"use strict";
let permissionBusy = false;
let busy = false, latest = null, expiry = 0;
function hide() { expiry = 0; $("bundle").value = ""; $("offer").hidden = true; }
function render() {
  const state = latest;
  $("pair").disabled = busy || !state || state.paired || state.blocked;
  $("revoke").hidden = !state || (!state.paired && !state.blocked && !expiry);
  $("revoke").disabled = busy;
  $("engine-control").disabled = permissionBusy || busy || !state?.paired || !!state?.blocked;
  if (!state) {
    $("connection").textContent = "Недоступно";
    $("connection").dataset.state = "";
    $("detail").textContent = "Нет актуального состояния вычислительного сервера.";
    $("engine-control").checked = false;
    hide();
    return;
  }
  if (!permissionBusy) $("engine-control").checked = !!state.engine_control;
  $("endpoint").textContent = state.endpoint;
  const labels = {listening:"Ожидает подключения",authenticating:"Авторизация",authenticated:"Подключено",stopped:"Остановлено"};
  $("connection").textContent = labels[state.transport] || "Недоступно";
  $("connection").dataset.state = state.transport === "authenticated" && !state.blocked ? "ready" : "";
  $("detail").textContent = state.blocked ? "Доступ заблокирован. Не перезапускай ПК до устранения ошибки сохранения ключей." :
    state.paired ? "Устройство сопряжено. Для подключения другого устройства отзови старое сопряжение." : "Создай код и вставь его на ноутбуке.";
  if (state.paired || state.blocked) hide();
  if (expiry) {
    const seconds = Math.max(0, Math.ceil((expiry - Date.now()) / 1000));
    if (!seconds) hide();
    else $("expiry").textContent = "Осталось " + Math.floor(seconds/60) + ":" + String(seconds%60).padStart(2,"0");
  }
}
const refresh = statusPoll(state => { latest = state; render(); }, () => { latest = null; render(); });
$("pair").onclick = async () => {
  busy = true; render(); error("");
  try {
    const offer = await api("/local/pair", {});
    $("bundle").value = offer.bundle; expiry = Date.now() + offer.expires_seconds * 1000;
    $("offer").hidden = false;
  } catch(e) { error(e.message); }
  finally { busy = false; render(); await refresh(); }
};
$("revoke").onclick = async () => {
  if (!confirm("Отозвать сопряжение? Активная работа ноутбука будет остановлена.")) return;
  busy = true; render(); error("");
  try { await api("/local/revoke", {}); hide(); }
  catch(e) { error(e.message); }
  finally { busy = false; await refresh(); render(); }
};
$("copy").onclick = async () => {
  try { await navigator.clipboard.writeText($("bundle").value); $("copy").textContent = "Скопировано"; }
  catch(_) { $("bundle").select(); error("Скопируй выделенный код вручную."); }
};
$("hide").onclick = () => { $("bundle").value = ""; $("offer").hidden = true; };
$("engine-control").onchange = async () => {
  permissionBusy = true; render(); error("");
  try { await api("/local/engine-control", {enabled:$("engine-control").checked}); }
  catch(e) { error(e.message); }
  finally { permissionBusy = false; await refresh(); render(); }
};
refresh(); setInterval(render,1000);