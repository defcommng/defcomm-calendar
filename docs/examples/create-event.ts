import { CalendarClient } from '@defcomm/calendar-sdk';

const client = new CalendarClient({
  baseUrl: process.env.DEFCOMM_CALENDAR_API_URL!,
  token: process.env.DEFCOMM_CALENDAR_API_KEY!,
});

const calendars = await client.listCalendars();
if (!calendars.length) throw new Error('Create a calendar before creating events');

const event = await client.createEvent({
  calendarId: calendars[0]!.id,
  title: 'Product planning',
  startsAt: '2026-11-25T09:00:00.000Z',
  endsAt: '2026-11-25T10:00:00.000Z',
  timezone: 'Africa/Lagos',
  attendees: [{ email: 'teammate@example.com', optional: false }],
  createMeetLink: false,
});

console.log(event.id, event.conferenceUrl);
