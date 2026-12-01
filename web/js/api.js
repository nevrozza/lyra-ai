// Shared JSON request handling. Mutations are never retried or coalesced.
export async function requestJson(path, data, options = {}) {
  const { method = data === undefined ? 'GET' : 'POST',
    errorMessage = response => `Ошибка HTTP ${response.status}`, ...init } = options;
  const response = await fetch(path, {
    ...init, method,
    ...(data !== undefined ? {
      headers: { 'Content-Type': 'application/json', ...init.headers },
      body: JSON.stringify(data),
    } : {}),
  });
  if (!response.ok) {
    const error = new Error((await response.text()) || errorMessage(response));
    error.status = response.status;
    throw error;
  }
  if (response.status !== 204) return response.json();
}

// A read requested while the same resource is loading needs a newer
// snapshot, not the existing in-flight response. Keep at most one trailing
// read per key. All callers of that trailing read receive its result.
export function createReadQueue(load) {
  const active = new Map();
  function start(key, entry) {
    Promise.resolve().then(() => load(key)).then(entry.resolve, entry.reject).finally(() => {
      if (entry.next) {
        active.set(key, entry.next);
        start(key, entry.next);
      } else {
        active.delete(key);
      }
    });
  }
  function entry() {
    const value = {};
    value.promise = new Promise((resolve, reject) => Object.assign(value, { resolve, reject }));
    return value;
  }
  return key => {
    const current = active.get(key);
    if (current) {
      current.next ??= entry();
      return current.next.promise;
    }
    const first = entry();
    active.set(key, first);
    start(key, first);
    return first.promise;
  };
}
