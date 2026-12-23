import type { Calendar, CalendarClientOptions, CalendarEvent, PublicCalendarEvent, CreateCalendarInput, CreateEventInput, FreeBusyInput, FreeBusyResult } from './types.js';

export class CalendarApiError extends Error {
  constructor(message: string, public status: number, public code?: string, public details?: unknown) { super(message); this.name = 'CalendarApiError'; }
}

type Envelope<T> = { data: T };
export class CalendarClient {
  private readonly baseUrl: string;
  private readonly token?: string;
  private readonly credentials: RequestCredentials;
  private readonly fetcher: typeof fetch;

  constructor(options: CalendarClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/$/, '');
    this.token = options.token;
    this.credentials = options.credentials ?? 'include';
    this.fetcher = options.fetch ?? fetch;
  }

  private async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers = new Headers(init.headers);
    headers.set('accept', 'application/json');
    if (init.body && !headers.has('content-type')) headers.set('content-type', 'application/json');
    if (this.token) headers.set('authorization', `Bearer ${this.token}`);
    const response = await this.fetcher(`${this.baseUrl}${path}`, { ...init, headers, credentials: this.credentials });
    if (response.status === 204) return undefined as T;
    const body = await response.json().catch(() => ({})) as any;
    if (!response.ok) throw new CalendarApiError(body?.error?.message ?? `Calendar API error (${response.status})`, response.status, body?.error?.code, body?.error?.details);
    return body as T;
  }


  async getPublicCalendar(id: string) {
    return (await this.request<Envelope<Pick<Calendar, 'id'|'name'|'description'|'timezone'|'color'>>>(`/v1/public/calendars/${encodeURIComponent(id)}`)).data;
  }
  async listPublicCalendarEvents(id: string, from: string | Date, to: string | Date) {
    const params = new URLSearchParams({ from: new Date(from).toISOString(), to: new Date(to).toISOString() });
    return (await this.request<Envelope<PublicCalendarEvent[]>>(`/v1/public/calendars/${encodeURIComponent(id)}/events?${params}`)).data;
  }

  async listCalendars() { return (await this.request<Envelope<Calendar[]>>('/v1/calendars')).data; }
  async createCalendar(input: CreateCalendarInput) { return (await this.request<Envelope<Calendar>>('/v1/calendars', { method: 'POST', body: JSON.stringify(input) })).data; }
  async getCalendar(id: string) { return (await this.request<Envelope<Calendar>>(`/v1/calendars/${encodeURIComponent(id)}`)).data; }
  async updateCalendar(id: string, input: Partial<CreateCalendarInput>) { return (await this.request<Envelope<Calendar>>(`/v1/calendars/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify(input) })).data; }
  async deleteCalendar(id: string) { await this.request<void>(`/v1/calendars/${encodeURIComponent(id)}`, { method: 'DELETE' }); }

  async listEvents(input: { calendarId?: string; calendarIds?: string[]; from?: string | Date; to?: string | Date } = {}) {
    const params = new URLSearchParams();
    if (input.calendarId) params.set('calendarId', input.calendarId);
    if (input.calendarIds?.length) params.set('calendarIds', input.calendarIds.join(','));
    if (input.from) params.set('from', new Date(input.from).toISOString());
    if (input.to) params.set('to', new Date(input.to).toISOString());
    return (await this.request<Envelope<CalendarEvent[]>>(`/v1/events?${params}`)).data;
  }
  async createEvent(input: CreateEventInput) {
    const payload = { ...input, startsAt: new Date(input.startsAt).toISOString(), endsAt: new Date(input.endsAt).toISOString() };
    return (await this.request<Envelope<CalendarEvent>>('/v1/events', { method: 'POST', body: JSON.stringify(payload) })).data;
  }
  async getEvent(id: string) { return (await this.request<Envelope<CalendarEvent>>(`/v1/events/${encodeURIComponent(id)}`)).data; }
  async updateEvent(id: string, input: Partial<CreateEventInput>) {
    const payload = { ...input, ...(input.startsAt ? { startsAt: new Date(input.startsAt).toISOString() } : {}), ...(input.endsAt ? { endsAt: new Date(input.endsAt).toISOString() } : {}) };
    return (await this.request<Envelope<CalendarEvent>>(`/v1/events/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify(payload) })).data;
  }
  async deleteEvent(id: string) { await this.request<void>(`/v1/events/${encodeURIComponent(id)}`, { method: 'DELETE' }); }
  async freeBusy(input: FreeBusyInput) {
    return (await this.request<Envelope<FreeBusyResult>>('/v1/freebusy', { method: 'POST', body: JSON.stringify({ ...input, from: new Date(input.from).toISOString(), to: new Date(input.to).toISOString() }) })).data;
  }

  async createApiKey(input: { name: string; scopes: string[]; expiresAt?: string | Date }) {
    const payload = { ...input, ...(input.expiresAt ? { expiresAt: new Date(input.expiresAt).toISOString() } : {}) };
    return (await this.request<Envelope<{ id:string;name:string;key_prefix:string;scopes:string[];secret:string;warning:string }>>('/v1/developer/api-keys', { method: 'POST', body: JSON.stringify(payload) })).data;
  }
  async listApiKeys() { return (await this.request<Envelope<Array<{id:string;name:string;key_prefix:string;scopes:string[];last_used_at:string|null;expires_at:string|null}>>>('/v1/developer/api-keys')).data; }
  async revokeApiKey(id: string) { await this.request<void>(`/v1/developer/api-keys/${encodeURIComponent(id)}`, { method: 'DELETE' }); }
  async createWebhook(input: { url: string; eventTypes: string[] }) {
    return (await this.request<Envelope<{id:string;url:string;eventTypes:string[];signingSecret:string;warning:string}>>('/v1/webhooks', { method: 'POST', body: JSON.stringify(input) })).data;
  }
  async listWebhooks() { return (await this.request<Envelope<Array<{id:string;url:string;eventTypes:string[];isActive:boolean}>>>('/v1/webhooks')).data; }
  async deleteWebhook(id: string) { await this.request<void>(`/v1/webhooks/${encodeURIComponent(id)}`, { method: 'DELETE' }); }
  async listWebhookDeliveries(limit = 50) { return (await this.request<Envelope<Array<{id:string;endpointId:string;eventType:string;status:string;attempts:number;lastStatusCode:number|null;lastError:string|null;createdAt:string}>>>(`/v1/webhooks/deliveries?limit=${limit}`)).data; }
  async retryWebhookDelivery(id: string) { return (await this.request<Envelope<{queued:boolean;deliveryId:string}>>(`/v1/webhooks/deliveries/${encodeURIComponent(id)}/retry`, { method: 'POST' })).data; }
  async getCalendarMembers(calendarId: string) { return (await this.request<Envelope<Array<{id:string;name:string;email:string;role:string}>>>(`/v1/calendars/${encodeURIComponent(calendarId)}/members`)).data; }
  async addCalendarMember(calendarId: string, input: { email: string; role: 'editor' | 'viewer' }) { return (await this.request<Envelope<{calendar_id:string;user_id:string;role:string}>>(`/v1/calendars/${encodeURIComponent(calendarId)}/members`, { method: 'POST', body: JSON.stringify(input) })).data; }
  async removeCalendarMember(calendarId: string, userId: string) { await this.request<void>(`/v1/calendars/${encodeURIComponent(calendarId)}/members/${encodeURIComponent(userId)}`, { method: 'DELETE' }); }
}
