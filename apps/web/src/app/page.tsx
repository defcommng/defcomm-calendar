import Link from 'next/link';

export default function HomePage() {
  return <main className="marketing-page">
    <nav className="marketing-nav"><Link href="/" className="brand"><span className="brand-mark">D</span> DefComm Calendar</Link><div><Link href="/login">Sign in</Link><Link href="/register" className="button button-primary">Get started</Link></div></nav>
    <section className="hero"><div className="eyebrow">A calendar that works across your tools</div><h1>Make time for<br/><span>what matters.</span></h1><p>Plan your days, coordinate teams, share availability and connect meetings — all from one calendar platform.</p><div className="hero-actions"><Link href="/register" className="button button-primary">Create your calendar <span>→</span></Link><Link href="/login" className="button button-ghost">Sign in</Link></div><div className="hero-note"><span className="online-dot"/> Personal calendars · Team calendars · Developer API</div>
      <div className="preview-card"><div className="preview-top"><b>My calendar</b><span>November 2026　⌄</span></div><div className="preview-days">{['MON','TUE','WED','THU','FRI','SAT','SUN'].map(d=><span key={d}>{d}</span>)}</div><div className="preview-grid">{Array.from({length:35},(_,i)=><div className={`preview-day ${i===17?'today':''}`} key={i}><span>{i<1?26:i>30?i-30:i}</span>{i===17&&<i/>}{[9,13,24].includes(i)&&<em/>}</div>)}</div><div className="preview-event"><span className="event-dot"/> Product planning <small>10:00 – 11:00</small><span className="event-meet">Meet</span></div></div>
    </section>
    <section className="feature-strip"><div><b>Personal and shared</b><span>One place for every calendar.</span></div><div><b>Scheduling built in</b><span>Find times that work for everyone.</span></div><div><b>Developer friendly</b><span>Bring calendars into your product.</span></div></section>
    <footer>© {new Date().getFullYear()} DefComm Calendar · Built for connected work.</footer>
  </main>;
}
