"use strict";
// Both owner interfaces run on separate loopback origins. Keep authentication
// and HTTP handling identical without sharing tokens across origins.
const $ = id => document.getElementById(id);
const fragment = location.hash.slice(1);
if (fragment) {
  sessionStorage.setItem("lyra-owner-token", fragment);
  history.replaceState(null, "", "/");
}
const token = sessionStorage.getItem("lyra-owner-token");

function error(message) {
  $("error").textContent = message;
  $("error").hidden = !message;
}
async function api(path, body) {
  if (!token) throw new Error("Открой ссылку владельца, выведенную при запуске Lyra.");
  const headers = {Authorization: "Bearer " + token};
  const options = {headers, cache: "no-store"};
  if (body !== undefined) {
    options.method = "POST";
    headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(body);
  }
  const response = await fetch(path, options);
  if (!response.ok) throw new Error(response.status === 401
    ? "Ссылка владельца устарела. Открой новую ссылку или перезапусти приложение."
    : await response.text() || "Ошибка сервера");
  return response.status === 204 ? null : response.json();
}

// Keep the last complete status only while polling succeeds. A request
// made during an older poll waits for a new poll, not its stale response.
function statusPoll(render, unavailable) {
  let active;
  let queued = false;
  async function poll() {
    try {
      render(await api("/local/status"));
    } catch (e) {
      unavailable();
      error(e.message);
    }
  }
  function refresh() {
    if (active) {
      queued = true;
      return active;
    }
    active = (async () => {
      do {
        queued = false;
        await poll();
      } while (queued);
    })().finally(() => { active = undefined; });
    return active;
  }
  // Periodic ticks must not enqueue follow-up polls indefinitely if the
  // local server is temporarily slow.
  setInterval(() => { if (!active) refresh(); }, 2000);
  return refresh;
}
