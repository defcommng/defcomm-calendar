'use client';
import Link from 'next/link';
import { FormEvent, useState } from 'react';
import { useRouter } from 'next/navigation';
import { useAuth } from '@/components/AuthProvider';

export default function RegisterPage() {
  const { register } = useAuth(); const router = useRouter();
  const [name,setName]=useState(''); const [email,setEmail]=useState(''); const [password,setPassword]=useState(''); const [busy,setBusy]=useState(false); const [error,setError]=useState('');
  async function submit(e:FormEvent){e.preventDefault();setBusy(true);setError('');try{await register(name,email,password);router.replace('/calendar');}catch(err){setError(err instanceof Error?err.message:'Unable to create account');}finally{setBusy(false);}}
  return <main className="auth-page"><Link href="/" className="brand"><span className="brand-mark">D</span> DefComm Calendar</Link><form className="auth-card" onSubmit={submit}><div className="eyebrow">GET STARTED</div><h1>Create your calendar</h1><p>Your schedule, shared on your terms.</p><label>Full name<input required minLength={2} maxLength={100} autoComplete="name" value={name} onChange={e=>setName(e.target.value)} placeholder="Your name"/></label><label>Email address<input type="email" required autoComplete="email" value={email} onChange={e=>setEmail(e.target.value)} placeholder="you@example.com"/></label><label>Password<input type="password" required minLength={10} autoComplete="new-password" value={password} onChange={e=>setPassword(e.target.value)} placeholder="At least 10 characters"/></label>{error&&<div className="form-error">{error}</div>}<button className="button button-primary full" disabled={busy}>{busy?'Creating account…':'Create account'}</button><div className="auth-switch">Already have an account? <Link href="/login">Sign in</Link></div></form></main>;
}
