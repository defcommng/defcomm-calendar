import React, { createContext, useCallback, useContext, useMemo, useState } from 'react';
import { CalendarClient } from '@defcomm/calendar-sdk';
import type { Calendar, CalendarEvent, CreateCalendarInput, CreateEventInput } from '@defcomm/calendar-sdk';

const CalendarContext = createContext<CalendarClient | null>(null);
export function CalendarProvider({ children, client, baseUrl, token }: {
  children: React.ReactNode; client?: CalendarClient; baseUrl?: string; token?: string;
}) {
  const instance = useMemo(() => {
    if (client) return client;
    if (!baseUrl) throw new Error('CalendarProvider requires a baseUrl or a preconfigured client');
    return new CalendarClient({ baseUrl, token });
  }, [client, baseUrl, token]);
  return <CalendarContext.Provider value={instance}>{children}</CalendarContext.Provider>;
}
export function useCalendarClient() {
  const client = useContext(CalendarContext);
  if (!client) throw new Error('Wrap your app in <CalendarProvider> before using calendar hooks');
  return client;
}

export function useCalendars() {
  const client = useCalendarClient();
  const [calendars,setCalendars] = useState<Calendar[]>([]);
  const [loading,setLoading] = useState(false);
  const [error,setError] = useState<Error | null>(null);
  const refresh = useCallback(async () => { setLoading(true);setError(null);try{setCalendars(await client.listCalendars());}catch(e){setError(e instanceof Error?e:new Error('Unable to load calendars'));throw e;}finally{setLoading(false);} },[client]);
  const create = useCallback(async (input:CreateCalendarInput) => { const calendar=await client.createCalendar(input);setCalendars(current=>[...current,calendar]);return calendar; },[client]);
  return { calendars, loading, error, refresh, create };
}

export function useCalendarEvents({calendarId,from,to,enabled=true}:{calendarId?:string;from:Date;to:Date;enabled?:boolean}) {
  const client=useCalendarClient();
  const [events,setEvents]=useState<CalendarEvent[]>([]);const [loading,setLoading]=useState(false);const [error,setError]=useState<Error|null>(null);
  const refresh=useCallback(async()=>{if(!enabled||!calendarId)return;setLoading(true);setError(null);try{setEvents(await client.listEvents({calendarId,from,to}));}catch(e){setError(e instanceof Error?e:new Error('Unable to load events'));throw e;}finally{setLoading(false);}},[client,calendarId,from,to,enabled]);
  const create=useCallback(async(input:CreateEventInput)=>{const event=await client.createEvent(input);setEvents(current=>[...current,event]);return event;},[client]);
  const remove=useCallback(async(id:string)=>{await client.deleteEvent(id);setEvents(current=>current.filter(event=>event.id!==id));},[client]);
  return {events,loading,error,refresh,create,remove};
}
