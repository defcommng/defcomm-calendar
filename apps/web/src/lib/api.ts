const API_URL = process.env.NEXT_PUBLIC_API_URL ?? 'http://localhost:4100';

export type ApiUser = { id: string; name: string; email: string };
export type Calendar = { id: string; name: string; description?: string | null; timezone: string; color: string; role: 'owner' | 'editor' | 'viewer'; is_default?: boolean };
export type CalendarEvent = {
  id: string; calendarId: string; title: string; description?: string | null; location?: string | null;
  startsAt: string; endsAt: string; timezone: string; allDay: boolean; status: string; color?: string;
  conferenceUrl?: string | null; attendees?: { id: string; email: string; name?: string; response: string }[];
};

export class ApiError extends Error {
  constructor(message: string, public status: number, public code?: string) { super(message); }
}

let refreshInFlight: Promise<boolean> | null = null;

async function refreshSession(): Promise<boolean> {
  if (!refreshInFlight) {
    refreshInFlight = (async () => {
      try {
        const response = await fetch(`${API_URL}/v1/auth/refresh`, {
          method: 'POST',
          credentials: 'include',
          headers: { accept: 'application/json' },
        });
        return response.ok;
      } catch {
        return false;
      } finally {
        // The promise is cleared by the caller after it has observed the result.
      }
    })();
  }
  const current = refreshInFlight;
  try {
    return await current;
  } finally {
    if (refreshInFlight === current) refreshInFlight = null;
  }
}

async function clearExpiredSession(): Promise<void> {
  try {
    // Logout is intentionally public and always clears both HttpOnly cookies,
    // including when the refresh cookie is already expired or revoked.
    await fetch(`${API_URL}/v1/auth/logout`, {
      method: 'POST',
      credentials: 'include',
      headers: { accept: 'application/json' },
    });
  } catch {
    // The UI must still discard the local user state if the API is unavailable.
  }
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new Event('defcomm:session-expired'));
  }
}

async function rawRequest<T>(path: string, init: RequestInit = {}, retry = true): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set('accept', 'application/json');
  if (init.body && !headers.has('content-type')) headers.set('content-type', 'application/json');
  const response = await fetch(`${API_URL}${path}`, { ...init, credentials: 'include', headers });
  if (response.status === 401 && retry && !['/v1/auth/refresh','/v1/auth/login','/v1/auth/register','/v1/auth/logout'].includes(path)) {
    const refreshed = await refreshSession();
    if (refreshed) return rawRequest<T>(path, init, false);
    await clearExpiredSession();
  }
  if (response.status === 204) return undefined as T;
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new ApiError(body?.error?.message ?? 'Request failed', response.status, body?.error?.code);
  return body as T;
}

export const api = {
  request: rawRequest,
  register: (data: { name: string; email: string; password: string }) => rawRequest<{ data: { user: ApiUser } }>('/v1/auth/register', { method: 'POST', body: JSON.stringify(data) }, false),
  login: (data: { email: string; password: string }) => rawRequest<{ data: { user: ApiUser } }>('/v1/auth/login', { method: 'POST', body: JSON.stringify(data) }, false),
  logout: () => rawRequest('/v1/auth/logout', { method: 'POST' }, false),
  me: () => rawRequest<{ data: ApiUser }>('/v1/auth/me'),
  calendars: () => rawRequest<{ data: Calendar[] }>('/v1/calendars'),
  createCalendar: (data: { name: string; timezone: string; color: string }) => rawRequest<{ data: Calendar }>('/v1/calendars', { method: 'POST', body: JSON.stringify(data) }),
  events: (calendarId: string, from: Date, to: Date) => {
    const params = new URLSearchParams({ calendarId, from: from.toISOString(), to: to.toISOString() });
    return rawRequest<{ data: CalendarEvent[] }>(`/v1/events?${params}`);
  },
  createEvent: (data: Record<string, unknown>) => rawRequest<{ data: CalendarEvent }>('/v1/events', { method: 'POST', body: JSON.stringify(data) }),
  updateEvent: (id: string, data: Record<string, unknown>) => rawRequest<{ data: CalendarEvent }>(`/v1/events/${id}`, { method: 'PATCH', body: JSON.stringify(data) }),
  deleteEvent: (id: string) => rawRequest<void>(`/v1/events/${id}`, { method: 'DELETE' }),

  createApiKey: (data: {name:string;scopes:string[]}) => rawRequest<{data:{id:string;name:string;secret:string;scopes:string[];warning:string}}>('/v1/developer/api-keys',{method:'POST',body:JSON.stringify(data)}),
  listApiKeys: () => rawRequest<{data:Array<{id:string;name:string;key_prefix:string;scopes:string[];last_used_at:string|null;created_at:string}>}>('/v1/developer/api-keys'),
  revokeApiKey: (id:string) => rawRequest<void>(`/v1/developer/api-keys/${id}`,{method:'DELETE'}),
  createWebhook: (data:{url:string;eventTypes:string[]}) => rawRequest<{data:{id:string;url:string;eventTypes:string[];signingSecret:string;warning:string}}>('/v1/webhooks',{method:'POST',body:JSON.stringify(data)}),
  listWebhooks: () => rawRequest<{data:Array<{id:string;url:string;eventTypes:string[];isActive:boolean;createdAt:string}>}>('/v1/webhooks'),
  deleteWebhook: (id:string) => rawRequest<void>(`/v1/webhooks/${id}`,{method:'DELETE'}),
  webhookDeliveries: () => rawRequest<{data:Array<{id:string;endpointId:string;eventType:string;status:string;attempts:number;lastStatusCode:number|null;lastError:string|null;createdAt:string}>}>('/v1/webhooks/deliveries'),
  retryWebhookDelivery: (id:string) => rawRequest<{data:{queued:boolean}}>(`/v1/webhooks/deliveries/${id}/retry`,{method:'POST'}),
};
