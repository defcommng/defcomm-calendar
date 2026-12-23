'use client';

import Link from 'next/link';
import { useRouter } from 'next/navigation';
import { FormEvent, useCallback, useEffect, useMemo, useState, type CSSProperties } from 'react';
import { api, ApiError, Calendar, CalendarEvent } from '@/lib/api';
import { useAuth } from './AuthProvider';

const monthFormatter = new Intl.DateTimeFormat('en', { month: 'long', year: 'numeric' });
type ViewMode = 'month' | 'week' | 'day' | 'agenda';
const dateFormatter = new Intl.DateTimeFormat('en', { weekday: 'long', month: 'long', day: 'numeric' });
const timeFormatter = new Intl.DateTimeFormat('en', { hour: 'numeric', minute: '2-digit' });
const pad = (n: number) => String(n).padStart(2, '0');
const dayKey = (date: Date) => `${date.getFullYear()}-${pad(date.getMonth()+1)}-${pad(date.getDate())}`;
const startOfMonthGrid = (date: Date) => { const first = new Date(date.getFullYear(), date.getMonth(), 1); const offset = (first.getDay()+6)%7; first.setDate(first.getDate()-offset); first.setHours(0,0,0,0); return first; };

export function CalendarApp() {
  const { user, loading, logout } = useAuth(); const router = useRouter();
  const [month,setMonth]=useState(()=>new Date()); const [selectedDate,setSelectedDate]=useState(()=>new Date()); const [view,setView]=useState<ViewMode>('month');
  const [calendars,setCalendars]=useState<Calendar[]>([]); const [events,setEvents]=useState<CalendarEvent[]>([]);
  const [visibleIds,setVisibleIds]=useState<string[]>([]); const [busy,setBusy]=useState(true); const [error,setError]=useState('');
  const [showEvent,setShowEvent]=useState(false); const [showCalendar,setShowCalendar]=useState(false);
  const [toast,setToast]=useState('');

  useEffect(()=>{ if(!loading&&!user) router.replace('/login'); },[loading,user,router]);

  const loadCalendars=useCallback(async()=>{
    const result=await api.calendars(); setCalendars(result.data);
    setVisibleIds(current=>current.length?current.filter(id=>result.data.some(c=>c.id===id)):result.data.map(c=>c.id));
  },[]);

  const loadEvents=useCallback(async(ids:string[])=>{
    if(!ids.length){setEvents([]);return;}
    const gridStart=startOfMonthGrid(month); const gridEnd=new Date(gridStart); gridEnd.setDate(gridEnd.getDate()+42);
    const merged=await Promise.all(ids.map(async id=>(await api.events(id,gridStart,gridEnd)).data));
    const byId=new Map<string,CalendarEvent>(); merged.flat().forEach(event=>byId.set(event.id,event));
    setEvents([...byId.values()]);
  },[month]);

  useEffect(()=>{ if(!user)return; setBusy(true); setError(''); loadCalendars().catch(e=>setError(e instanceof Error?e.message:'Could not load calendars')).finally(()=>setBusy(false)); },[user,loadCalendars]);
  useEffect(()=>{ if(!user||!calendars.length)return; loadEvents(visibleIds).catch(e=>setError(e instanceof Error?e.message:'Could not load events')); },[user,calendars.length,visibleIds,loadEvents]);

  const gridDays=useMemo(()=>{const start=startOfMonthGrid(month);return Array.from({length:42},(_,i)=>{const date=new Date(start);date.setDate(start.getDate()+i);return date;});},[month]);
  const visibleDays=useMemo(()=>{if(view==='month')return gridDays;if(view==='day')return [new Date(selectedDate)];const start=new Date(selectedDate);start.setDate(start.getDate()-((start.getDay()+6)%7));start.setHours(0,0,0,0);return Array.from({length:7},(_,i)=>{const date=new Date(start);date.setDate(start.getDate()+i);return date;});},[view,gridDays,selectedDate]);
  const heading= view==='month' ? monthFormatter.format(month) : view==='week' ? `${visibleDays[0]?.toLocaleDateString('en',{month:'short',day:'numeric'})} – ${visibleDays[6]?.toLocaleDateString('en',{month:'short',day:'numeric',year:'numeric'})}` : view==='day' ? dateFormatter.format(selectedDate) : 'Agenda';
  const eventsByDay=useMemo(()=>{const map=new Map<string,CalendarEvent[]>();for(const event of events){const key=dayKey(new Date(event.startsAt));map.set(key,[...(map.get(key)??[]),event]);}for(const list of map.values())list.sort((a,b)=>a.startsAt.localeCompare(b.startsAt));return map;},[events]);
  const selectedEvents=eventsByDay.get(dayKey(selectedDate))??[];
  const agendaStart = new Date(selectedDate); agendaStart.setHours(0,0,0,0);
  const agendaEvents = (view === 'agenda'
    ? events.filter(event => visibleIds.includes(event.calendarId) && new Date(event.endsAt) >= agendaStart)
    : selectedEvents.filter(event => visibleIds.includes(event.calendarId)))
    .slice().sort((a,b)=>a.startsAt.localeCompare(b.startsAt));

  const moveMonth=(delta:number)=>{setMonth(current=>new Date(current.getFullYear(),current.getMonth()+delta,1));};
  const navigatePeriod=(delta:number)=>{const next=new Date(selectedDate);if(view==='month'){next.setFullYear(month.getFullYear(),month.getMonth()+delta);next.setDate(Math.min(next.getDate(),new Date(next.getFullYear(),next.getMonth()+1,0).getDate()));}else if(view==='week')next.setDate(next.getDate()+7*delta);else next.setDate(next.getDate()+delta);setSelectedDate(next);setMonth(new Date(next.getFullYear(),next.getMonth(),1));};
  const goToday=()=>{const today=new Date();setMonth(today);setSelectedDate(today);};
  const toggleCalendar=(id:string)=>setVisibleIds(current=>current.includes(id)?current.filter(x=>x!==id):[...current,id]);
  const notify=(message:string)=>{setToast(message);setTimeout(()=>setToast(''),3000);};

  async function handleLogout(){await logout();router.replace('/');}
  async function deleteEvent(eventId:string){if(!confirm('Delete this event?'))return;try{await api.deleteEvent(eventId);setEvents(current=>current.filter(e=>e.id!==eventId));notify('Event deleted');}catch(e){setError(e instanceof Error?e.message:'Could not delete event');}}
  async function createCalendar(input:{name:string;color:string}){const result=await api.createCalendar({name:input.name,color:input.color,timezone:Intl.DateTimeFormat().resolvedOptions().timeZone||'UTC'});setCalendars(current=>[...current,result.data]);setVisibleIds(current=>[...current,result.data.id]);setShowCalendar(false);notify('Calendar created');}

  if(loading||(!user&&typeof window!=='undefined'))return <div className="app-loading"><span className="loading-mark">D</span><p>Opening your calendar…</p></div>;
  if(!user)return null;

  return <div className="calendar-app">
    <header className="topbar"><Link href="/" className="brand"><span className="brand-mark">D</span><span>DefComm Calendar</span></Link><div className="topbar-center"><button className="today-button" onClick={goToday}>Today</button><button className="icon-button" aria-label="Previous month" onClick={()=>navigatePeriod(-1)}>‹</button><button className="icon-button" aria-label="Next period" onClick={()=>navigatePeriod(1)}>›</button><h1>{heading}</h1></div><div className="topbar-user"><span className="avatar">{user.name.slice(0,1).toUpperCase()}</span><span className="user-name">{user.name}</span><button className="text-button" onClick={handleLogout}>Sign out</button></div></header>
    <div className="calendar-layout">
      <aside className="sidebar"><button className="create-button" onClick={()=>setShowEvent(true)}><span>＋</span> Create</button>
        <div className="mini-month"><div className="mini-month-head"><b>{monthFormatter.format(month)}</b><span><button onClick={()=>moveMonth(-1)}>‹</button><button onClick={()=>moveMonth(1)}>›</button></span></div><div className="mini-week">{['M','T','W','T','F','S','S'].map((x,i)=><span key={i}>{x}</span>)}</div><div className="mini-grid">{gridDays.map((date,i)=><button key={i} className={`${date.getMonth()!==month.getMonth()?'muted':''} ${dayKey(date)===dayKey(selectedDate)?'selected':''} ${dayKey(date)===dayKey(new Date())?'today':''}`} onClick={()=>setSelectedDate(date)}>{date.getDate()}</button>)}</div></div>
        <div className="sidebar-section"><div className="sidebar-heading">My calendars <button onClick={()=>setShowCalendar(true)} aria-label="Add calendar">＋</button></div>{calendars.map(calendar=><label className="calendar-toggle" key={calendar.id}><input type="checkbox" checked={visibleIds.includes(calendar.id)} onChange={()=>toggleCalendar(calendar.id)}/><span className="calendar-color" style={{background:calendar.color}}/><span>{calendar.name}</span></label>)}</div>
        <div className="sidebar-bottom"><span className="status-pill"><i/> Calendar service connected</span><Link href="/calendar/developers">Developer console ↗</Link></div>
      </aside>
      <main className="calendar-main"><div className="calendar-toolbar"><div><span className="view-label">{view.toUpperCase()}</span><span className="timezone-label">{Intl.DateTimeFormat().resolvedOptions().timeZone}</span></div><div className="toolbar-actions"><div className="view-switch">{(['month','week','day','agenda'] as ViewMode[]).map(mode=><button key={mode} className={view===mode?'active':''} onClick={()=>setView(mode)}>{mode[0].toUpperCase()+mode.slice(1)}</button>)}</div><button className="button button-small button-outline" onClick={()=>setShowEvent(true)}>＋ Event</button></div></div>
        {view!=='agenda'&&<div className={`month-grid ${view==='week'?'week-mode':''} ${view==='day'?'day-mode':''}`}><div className="weekday-row">{visibleDays.map((d,i)=><div key={i}>{view==='day'?d.toLocaleDateString('en',{weekday:'long',month:'short',day:'numeric'}):d.toLocaleDateString('en',{weekday:'short'})}</div>)}</div><div className="month-cells">{visibleDays.map((date,i)=>{const key=dayKey(date);const dayEvents=(eventsByDay.get(key)??[]).filter(e=>visibleIds.includes(e.calendarId));return <button key={i} className={`month-cell ${view==='month'&&date.getMonth()!==month.getMonth()?'outside':''} ${key===dayKey(selectedDate)?'active':''} ${key===dayKey(new Date())?'current-day':''}`} onClick={()=>{setSelectedDate(date);if(date.getMonth()!==month.getMonth()||date.getFullYear()!==month.getFullYear())setMonth(new Date(date.getFullYear(),date.getMonth(),1));}}><span className="cell-date">{date.getDate()}</span><span className="cell-events">{dayEvents.slice(0,3).map(event=>{const calendar=calendars.find(c=>c.id===event.calendarId);return <span key={event.id} className="event-chip" style={{'--event-color':calendar?.color??'#4263eb'} as CSSProperties}>{event.allDay?'':timeFormatter.format(new Date(event.startsAt))+' '}{event.title}</span>;})}{dayEvents.length>3&&<span className="more-events">+{dayEvents.length-3} more</span>}</span></button>;})}</div></div>}
        <section className="day-agenda"><div className="agenda-heading"><div><span className="eyebrow">{view==='agenda'?'UPCOMING SCHEDULE':'SELECTED DAY'}</span><h2>{view==='agenda'?'Upcoming events':dateFormatter.format(selectedDate)}</h2></div><button className="text-button" onClick={()=>setShowEvent(true)}>＋ Add event</button></div>{error&&<div className="inline-error">{error}</div>}{busy?<div className="agenda-empty">Loading events…</div>:agendaEvents.length===0?<div className="agenda-empty"><span className="empty-icon">✳</span><b>No events scheduled</b><span>Your day is open. Add an event when you're ready.</span><button className="button button-outline button-small" onClick={()=>setShowEvent(true)}>Create an event</button></div>:<div className="agenda-list">{agendaEvents.map(event=>{const calendar=calendars.find(c=>c.id===event.calendarId);return <article className="agenda-event" key={event.id}><div className="agenda-time">{event.allDay?'All day':timeFormatter.format(new Date(event.startsAt))}<small>{event.allDay?'':timeFormatter.format(new Date(event.endsAt))}</small></div><div className="agenda-event-bar" style={{background:calendar?.color??'#4263eb'}}/><div className="agenda-event-content"><b>{event.title}</b><span>{calendar?.name??'Calendar'}{event.location?` · ${event.location}`:''}</span>{event.description&&<p>{event.description}</p>}{event.conferenceUrl&&<a href={event.conferenceUrl} target="_blank" rel="noreferrer">Join meeting ↗</a>}</div><button className="delete-event" onClick={()=>deleteEvent(event.id)} title="Delete event">×</button></article>;})}</div>}</section>
      </main>
    </div>
    {showEvent&&<EventModal calendars={calendars.filter(c=>c.role!=='viewer')} visibleIds={visibleIds} date={selectedDate} onClose={()=>setShowEvent(false)} onCreate={async(data)=>{const result=await api.createEvent(data);setEvents(current=>[...current,result.data]);setShowEvent(false);notify('Event created');}}/>}
    {showCalendar&&<CalendarModal onClose={()=>setShowCalendar(false)} onCreate={createCalendar}/>}
    {toast&&<div className="toast">✓ {toast}</div>}
  </div>;
}

function EventModal({calendars,visibleIds,date,onClose,onCreate}:{calendars:Calendar[];visibleIds:string[];date:Date;onClose:()=>void;onCreate:(data:Record<string,unknown>)=>Promise<void>}){
  const defaultCalendar=calendars.find(c=>visibleIds.includes(c.id))??calendars[0];
  const [title,setTitle]=useState('');const [calendarId,setCalendarId]=useState(defaultCalendar?.id??'');const [startTime,setStartTime]=useState('10:00');const [endTime,setEndTime]=useState('11:00');const [description,setDescription]=useState('');const [location,setLocation]=useState('');const [attendees,setAttendees]=useState('');const [createMeetLink,setCreateMeetLink]=useState(false);const [allDay,setAllDay]=useState(false);const [busy,setBusy]=useState(false);const [error,setError]=useState('');
  const dateValue=dayKey(date);
  async function submit(e:FormEvent){e.preventDefault();setError('');if(!calendarId){setError('Create a calendar before adding events');return;}const startsAt=new Date(`${dateValue}T${allDay?'00:00':startTime}:00`);const endsAt=new Date(`${dateValue}T${allDay?'23:59':endTime}:00`);if(endsAt<=startsAt){setError('End time must be after start time');return;}setBusy(true);try{await onCreate({calendarId,title,description:description||undefined,location:location||undefined,startsAt:startsAt.toISOString(),endsAt:endsAt.toISOString(),timezone:Intl.DateTimeFormat().resolvedOptions().timeZone||'UTC',allDay,attendees:attendees.split(',').map(x=>x.trim()).filter(Boolean).map(email=>({email})),createMeetLink});}catch(e){setError(e instanceof Error?e.message:'Unable to create event');}finally{setBusy(false);}}
  return <div className="modal-backdrop" onMouseDown={onClose}><form className="event-modal" onSubmit={submit} onMouseDown={e=>e.stopPropagation()}><div className="modal-head"><span className="eyebrow">NEW EVENT</span><button type="button" className="close-button" onClick={onClose}>×</button></div><input className="event-title-input" autoFocus required maxLength={250} placeholder="Add title" value={title} onChange={e=>setTitle(e.target.value)}/><div className="modal-fields"><label><span>Calendar</span><select value={calendarId} onChange={e=>setCalendarId(e.target.value)}>{calendars.map(c=><option value={c.id} key={c.id}>{c.name}</option>)}</select></label><label><span>Date</span><input type="date" value={dateValue} readOnly/></label><div className="time-fields"><label><span>Start</span><input type="time" value={startTime} disabled={allDay} onChange={e=>setStartTime(e.target.value)}/></label><label><span>End</span><input type="time" value={endTime} disabled={allDay} onChange={e=>setEndTime(e.target.value)}/></label></div><label className="check-row"><input type="checkbox" checked={allDay} onChange={e=>setAllDay(e.target.checked)}/> All day</label><label><span>Guests · comma-separated emails</span><input type="text" value={attendees} onChange={e=>setAttendees(e.target.value)} placeholder="alex@example.com, sam@example.com"/></label><label><span>Location</span><input value={location} onChange={e=>setLocation(e.target.value)} placeholder="Add a location"/></label><label><span>Description</span><textarea rows={3} value={description} onChange={e=>setDescription(e.target.value)} placeholder="Add notes or an agenda"/></label><label className="check-row"><input type="checkbox" checked={createMeetLink} onChange={e=>setCreateMeetLink(e.target.checked)}/> Add a DefComm Meet link</label></div>{error&&<div className="form-error">{error}</div>}<div className="modal-actions"><button type="button" className="button button-ghost" onClick={onClose}>Cancel</button><button className="button button-primary" disabled={busy}>{busy?'Saving…':'Save event'}</button></div></form></div>;
}

function CalendarModal({onClose,onCreate}:{onClose:()=>void;onCreate:(v:{name:string;color:string})=>Promise<void>}){
  const [name,setName]=useState('');const [color,setColor]=useState('#2563eb');const [busy,setBusy]=useState(false);const [error,setError]=useState('');
  async function submit(e:FormEvent){e.preventDefault();setBusy(true);setError('');try{await onCreate({name,color});}catch(e){setError(e instanceof Error?e.message:'Unable to create calendar');}finally{setBusy(false);}}
  return <div className="modal-backdrop" onMouseDown={onClose}><form className="small-modal" onSubmit={submit} onMouseDown={e=>e.stopPropagation()}><div className="modal-head"><h2>New calendar</h2><button type="button" className="close-button" onClick={onClose}>×</button></div><label>Calendar name<input required maxLength={120} value={name} onChange={e=>setName(e.target.value)} placeholder="e.g. Work"/></label><label>Calendar colour<input type="color" value={color} onChange={e=>setColor(e.target.value)}/></label>{error&&<div className="form-error">{error}</div>}<div className="modal-actions"><button type="button" className="button button-ghost" onClick={onClose}>Cancel</button><button className="button button-primary" disabled={busy}>{busy?'Creating…':'Create calendar'}</button></div></form></div>;
}
