'use client';
import Link from 'next/link';
import { useState } from 'react';
import type { FormEvent } from 'react';
import { useRouter } from 'next/navigation';
import { useAuth } from '@/components/AuthProvider';

export default function LoginPage() {
  const { login, error } = useAuth(); const router = useRouter();
  const [email,setEmail]=useState(''); const [password,setPassword]=useState(''); const [busy,setBusy]=useState(false); const [localError,setLocalError]=useState('');
  async function submit(e:FormEvent){e.preventDefault();setBusy(true);setLocalError('');try{await login(email,password);const requested=new URLSearchParams(window.location.search).get('next');const safeNext=requested&&requested.startsWith('/')&&!requested.startsWith('//')?requested:'/calendar';router.replace(safeNext);}catch(err){setLocalError(err instanceof Error?err.message:'Sign in failed');}finally{setBusy(false);}}
  return <main className="auth-page"><Link href="/" className="brand"><span className="brand-mark">D</span> DefComm Calendar</Link><form className="auth-card" onSubmit={submit}><div className="eyebrow">WELCOME BACK</div><h1>Sign in</h1><p>Use the same DefComm account you use for DefComm Meeting and other DefComm products.</p><label>Email address<input type="email" required autoComplete="email" value={email} onChange={e=>setEmail(e.target.value)} placeholder="you@example.com"/></label><label>Password<input type="password" required autoComplete="current-password" value={password} onChange={e=>setPassword(e.target.value)} placeholder="Your password"/></label>{(localError||error)&&<div className="form-error">{localError||error}</div>}<button className="button button-primary full" disabled={busy}>{busy?'Signing in…':'Sign in'}</button><div className="auth-switch">New to DefComm Calendar? <Link href="/register">Create an account</Link></div></form></main>;
}
