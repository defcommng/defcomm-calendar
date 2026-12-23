export type CalendarRole = 'owner' | 'editor' | 'viewer';
export type EventStatus = 'confirmed' | 'tentative' | 'cancelled';
export type AttendeeResponse = 'needs_action' | 'accepted' | 'declined' | 'tentative';

export interface Calendar {
  id: string; name: string; description: string | null; timezone: string; color: string;
  visibility: 'private' | 'public'; role: CalendarRole; owner_id?: string;
}
export interface Attendee {
  id?: string; email: string; name?: string | null; response?: AttendeeResponse; optional?: boolean;
}
export interface CalendarEvent {
  id: string; calendarId: string; organizerId: string; title: string; description: string | null;
  location: string | null; startsAt: string; endsAt: string; timezone: string; allDay: boolean;
  recurrenceRule: string | null; status: EventStatus; visibility: 'default' | 'private' | 'public';
  conferenceProvider: string | null; conferenceUrl: string | null; attendees: Attendee[];
}
export interface PublicCalendarEvent { id: string; calendarId: string; title: string; description: string | null; location: string | null; startsAt: string; endsAt: string; timezone: string; allDay: boolean; status: EventStatus; visibility: 'default' | 'public'; conferenceUrl: string | null; }
export interface CreateCalendarInput {
  name: string; description?: string; timezone?: string; color?: string;
  visibility?: 'private' | 'public';
}
export interface CreateEventInput {
  calendarId: string; title: string; startsAt: string | Date; endsAt: string | Date;
  description?: string; location?: string; timezone?: string; allDay?: boolean;
  recurrenceRule?: string; status?: EventStatus; visibility?: 'default' | 'private' | 'public';
  attendees?: Array<Pick<Attendee, 'email' | 'name' | 'optional'>>; createMeetLink?: boolean;
}
export interface FreeBusyInput { calendarIds: string[]; from: string | Date; to: string | Date; }
export interface FreeBusyResult { from: string; to: string; busy: Array<{ calendarId: string; startsAt: string; endsAt: string; status: EventStatus }> }
export interface CalendarClientOptions {
  baseUrl: string;
  /** Server-side API key or access token. Do not expose secret API keys in browser bundles. */
  token?: string;
  /** Browser session cookie authentication. */
  credentials?: RequestCredentials;
  fetch?: typeof fetch;
}
