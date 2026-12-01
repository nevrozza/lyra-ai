"use strict";
const fragment = location.hash.slice(1);
if (fragment) {
  sessionStorage.setItem("lyra-compute-owner-token", fragment);
  history.replaceState(null, "", "/");
}
const token = sessionStorage.getItem("lyra-compute-owner-token");
const $ = id => document.getElementById(id);
let permissionBusy = false;
let busy = false, refreshing = false, latest = null, expiry = 0;
function error(message) { $("error").textContent = message; $("error").hidden = !message; }
async function api(path, method = "GET", body) {
  if (!token) throw new Error("Открой ссылку владельца, выведенную при запуске Lyra Compute.");
  const options = {method, headers:{Authorization:"Bearer " + token},cache:"no-store"};
  if (body !== undefined) { options.headers["Content-Type"] = "application/json"; options.body = JSON.stringify(body); }
  const response = await fetch(path, options);
  if (!response.ok) throw new Error(response.status === 401 ? "Открой новую ссылку владельца." : await response.text() || "Ошибка сервера");
  return response.status === 204 ? null : response.json();
}
function hide() { expiry = 0; $("bundle").value = ""; $("offer").hidden = true; }
function render() {
  const state = latest;
  $("pair").disabled = busy || !state || state.paired || state.blocked;
  $("revoke").hidden = !state || (!state.paired && !state.blocked && !expiry);
  $("revoke").disabled = busy;
  $("engine-control").disabled = permissionBusy || busy || !state?.paired || !!state?.blocked;
  if (!state) return;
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
async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try { latest = await api("/local/status"); render(); }
  catch(e) { error(e.message); }
  finally { refreshing = false; }
}
$("pair").onclick = async () => {
  busy = true; render(); error("");
  try {
    const offer = await api("/local/pair", "POST");
    $("bundle").value = offer.bundle; expiry = Date.now() + offer.expires_seconds * 1000;
    $("offer").hidden = false;
  } catch(e) { error(e.message); }
  finally { busy = false; render(); await refresh(); }
};
$("revoke").onclick = async () => {
  if (!confirm("Отозвать сопряжение? Активная работа ноутбука будет остановлена.")) return;
  busy = true; render(); error("");
  try { await api("/local/revoke", "POST"); hide(); }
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
  try { await api("/local/engine-control", "POST", {enabled:$("engine-control").checked}); }
  catch(e) { error(e.message); }
  finally { permissionBusy = false; await refresh(); render(); }
};
refresh(); setInterval(refresh,2000); setInterval(render,1000);