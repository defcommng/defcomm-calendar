const API_URL = process.env.NEXT_PUBLIC_API_URL ?? "http://localhost:4100";

export type ApiUser = {
  id: string;
  user_enid?: string;
  name: string;
  email: string;
  avatarUrl?: string | null;
  role?: string | null;
};
export type Calendar = {
  id: string;
  name: string;
  description?: string | null;
  timezone: string;
  color: string;
  role: "owner" | "editor" | "viewer";
  is_default?: boolean;
};
export type CalendarEvent = {
  id: string;
  calendarId: string;
  title: string;
  description?: string | null;
  location?: string | null;
  startsAt: string;
  endsAt: string;
  timezone: string;
  allDay: boolean;
  status: string;
  color?: string;
  conferenceUrl?: string | null;
  meetingRoomId?: string | null;
  meetingRoomCode?: string | null;
  meetingStatus?:
    | "none"
    | "provisioning"
    | "ready"
    | "failed"
    | "needs_reconciliation";
  attendees?: { id: string; email: string; name?: string; response: string }[];
  isInvitation?: boolean;
  invitationResponse?: string | null;
};
export type CalendarInvitations = {
  calendar: { id: string; calendarId: string; calendarName: string; email: string; role: string; status: string; createdAt: string }[];
  events: { id: string; eventId: string; title: string; startsAt: string; endsAt: string; timezone: string; calendarName: string; organizerName: string; response: string; meetingUrl?: string | null }[];
};

export class ApiError extends Error {
  constructor(
    message: string,
    public status: number,
    public code?: string,
  ) {
    super(message);
  }
}

async function clearExpiredSession(): Promise<void> {
  try {
    // The upstream DefComm access token is verified on each API request. There
    // is no Calendar-owned refresh token: a 401 means sign in to DefComm again.
    await fetch(`${API_URL}/v1/auth/logout`, {
      method: "POST",
      credentials: "include",
      headers: { accept: "application/json" },
    });
  } catch {
    // Clear client auth state even while the API is unavailable.
  }
  if (typeof window !== "undefined")
    window.dispatchEvent(new Event("defcomm:session-expired"));
}

async function rawRequest<T>(
  path: string,
  init: RequestInit = {},
  retry = true,
): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set("accept", "application/json");
  if (init.body && !headers.has("content-type"))
    headers.set("content-type", "application/json");
  const response = await fetch(`${API_URL}${path}`, {
    ...init,
    credentials: "include",
    headers,
  });
  if (
    response.status === 401 &&
    retry &&
    !["/v1/auth/login", "/v1/auth/register", "/v1/auth/logout"].includes(path)
  ) {
    await clearExpiredSession();
  }
  if (response.status === 204) return undefined as T;
  const body = await response.json().catch(() => ({}));
  if (!response.ok)
    throw new ApiError(
      body?.error?.message ?? "Request failed",
      response.status,
      body?.error?.code,
    );
  return body as T;
}

export const api = {
  request: rawRequest,
  register: (data: {
    name: string;
    email: string;
    phone: string;
    password: string;
  }) =>
    rawRequest<{
      data: { registered: boolean; requiresLogin: boolean; message: string };
    }>(
      "/v1/auth/register",
      { method: "POST", body: JSON.stringify(data) },
      false,
    ),
  login: (data: { email: string; password: string }) =>
    rawRequest<{ data: { user: ApiUser } }>(
      "/v1/auth/login",
      { method: "POST", body: JSON.stringify(data) },
      false,
    ),
  // Accept an existing token issued by DefComm Identity. The Calendar API
  // verifies it against GET /api/user/profile before creating its HttpOnly
  // session cookie; this token is never stored in browser storage.
  loginWithDefcommToken: (accessToken: string) =>
    rawRequest<{ data: { user: ApiUser } }>(
      "/v1/auth/login",
      {
        method: "POST",
        headers: { authorization: `Bearer ${accessToken}` },
        body: "{}",
      },
      false,
    ),
  logout: () => rawRequest("/v1/auth/logout", { method: "POST" }, false),
  me: () => rawRequest<{ data: ApiUser }>("/v1/auth/me"),
  calendars: () => rawRequest<{ data: Calendar[] }>("/v1/calendars"),
  invitations: () => rawRequest<{ data: CalendarInvitations }>("/v1/invitations"),
  respondCalendarInvitation: (id: string, response: "accepted" | "declined") => rawRequest(`/v1/calendar-invitations/${id}/respond`, { method: "POST", body: JSON.stringify({ response }) }),
  respondEventInvitation: (id: string, response: "accepted" | "declined" | "tentative") => rawRequest(`/v1/events/${id}/response`, { method: "POST", body: JSON.stringify({ response }) }),
  eventIcsUrl: (id: string) => `${API_URL}/v1/events/${id}/ics`,
  eventsForUser: (from: Date, to: Date) => { const params = new URLSearchParams({ from: from.toISOString(), to: to.toISOString() }); return rawRequest<{data:CalendarEvent[]}>(`/v1/events?${params}`); },
  createCalendar: (data: { name: string; timezone: string; color: string }) =>
    rawRequest<{ data: Calendar }>("/v1/calendars", {
      method: "POST",
      body: JSON.stringify(data),
    }),
  calendarMembers: (id: string) => rawRequest<{data:{id:string;name?:string|null;email:string;role:string;status?:string;createdAt?:string}[]}>(`/v1/calendars/${id}/members`),
  addCalendarMember: (id: string, email: string, role: "viewer" | "editor") => rawRequest(`/v1/calendars/${id}/members`, { method: "POST", body: JSON.stringify({ email, role }) }),
  events: (calendarId: string, from: Date, to: Date) => {
    const params = new URLSearchParams({
      calendarId,
      from: from.toISOString(),
      to: to.toISOString(),
    });
    return rawRequest<{ data: CalendarEvent[] }>(`/v1/events?${params}`);
  },
  createEvent: (data: Record<string, unknown>) =>
    rawRequest<{ data: CalendarEvent }>("/v1/events", {
      method: "POST",
      body: JSON.stringify(data),
    }),
  updateEvent: (id: string, data: Record<string, unknown>) =>
    rawRequest<{ data: CalendarEvent }>(`/v1/events/${id}`, {
      method: "PATCH",
      body: JSON.stringify(data),
    }),
  deleteEvent: (id: string) =>
    rawRequest<void>(`/v1/events/${id}`, { method: "DELETE" }),
  reconcileMeeting: (id: string) =>
    rawRequest<{ data: CalendarEvent }>(`/v1/events/${id}/meeting/reconcile`, {
      method: "POST",
    }),
  testEmail: () =>
    rawRequest<{
      data: {
        queued: boolean;
        deliveryId: string;
        recipient: string;
        message: string;
      };
    }>("/v1/email/test", { method: "POST" }),
  retryEmailDelivery: (id: string) =>
    rawRequest<{ data: { queued: boolean; deliveryId: string } }>(
      `/v1/email/deliveries/${id}/retry`,
      { method: "POST" },
    ),
  emailDeliveries: (limit = 50) =>
    rawRequest<{
      data: Array<{
        id: string;
        eventId: string | null;
        recipientEmail: string;
        template: string;
        status: string;
        providerStatus: string | null;
        providerMessageId: string | null;
        providerDeliveredAt: string | null;
        providerFailureReason: string | null;
        outcomeUncertain: boolean;
        attempts: number;
        lastError: string | null;
        sentAt: string | null;
        createdAt: string;
      }>;
    }>(`/v1/email/deliveries?limit=${limit}`),

  createApiKey: (data: { name: string; scopes: string[] }) =>
    rawRequest<{
      data: {
        id: string;
        name: string;
        secret: string;
        scopes: string[];
        warning: string;
      };
    }>("/v1/developer/api-keys", {
      method: "POST",
      body: JSON.stringify(data),
    }),
  listApiKeys: () =>
    rawRequest<{
      data: Array<{
        id: string;
        name: string;
        key_prefix: string;
        scopes: string[];
        last_used_at: string | null;
        created_at: string;
      }>;
    }>("/v1/developer/api-keys"),
  revokeApiKey: (id: string) =>
    rawRequest<void>(`/v1/developer/api-keys/${id}`, { method: "DELETE" }),
  createWebhook: (data: { url: string; eventTypes: string[] }) =>
    rawRequest<{
      data: {
        id: string;
        url: string;
        eventTypes: string[];
        signingSecret: string;
        warning: string;
      };
    }>("/v1/webhooks", { method: "POST", body: JSON.stringify(data) }),
  listWebhooks: () =>
    rawRequest<{
      data: Array<{
        id: string;
        url: string;
        eventTypes: string[];
        isActive: boolean;
        createdAt: string;
      }>;
    }>("/v1/webhooks"),
  deleteWebhook: (id: string) =>
    rawRequest<void>(`/v1/webhooks/${id}`, { method: "DELETE" }),
  webhookDeliveries: () =>
    rawRequest<{
      data: Array<{
        id: string;
        endpointId: string;
        eventType: string;
        status: string;
        attempts: number;
        lastStatusCode: number | null;
        lastError: string | null;
        createdAt: string;
      }>;
    }>("/v1/webhooks/deliveries"),
  retryWebhookDelivery: (id: string) =>
    rawRequest<{ data: { queued: boolean } }>(
      `/v1/webhooks/deliveries/${id}/retry`,
      { method: "POST" },
    ),
};
