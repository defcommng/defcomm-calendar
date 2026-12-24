'use client';
import Link from 'next/link';
import { useState } from 'react';
import type { FormEvent } from 'react';
import { useAuth } from '@/components/AuthProvider';

export default function RegisterPage() {
  const { register } = useAuth();
  const [name,setName]=useState('');
  const [email,setEmail]=useState('');
  const [phone,setPhone]=useState('');
  const [password,setPassword]=useState('');
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  const [success,setSuccess]=useState('');
  async function submit(e:FormEvent){
    e.preventDefault();setBusy(true);setError('');setSuccess('');
    try {
      await register(name.trim(),email.trim(),phone.trim(),password);
      setPassword('');
      setSuccess('Your registration was submitted to DefComm. Complete any verification requested by DefComm, then sign in with the same account.');
    } catch(err) {
      setError(err instanceof Error?err.message:'Unable to create account');
    } finally { setBusy(false); }
  }
  return <main className="auth-page"><Link href="/" className="brand"><span className="brand-mark">D</span> DefComm Calendar</Link><form className="auth-card" onSubmit={submit}><div className="eyebrow">DEFCOMM ACCOUNT</div><h1>Create your account</h1><p>Use your existing DefComm identity across DefComm products.</p><label>Full name<input required minLength={2} maxLength={100} autoComplete="name" value={name} onChange={e=>setName(e.target.value)} placeholder="Your name" disabled={Boolean(success)}/></label><label>Email address<input type="email" required autoComplete="email" value={email} onChange={e=>setEmail(e.target.value)} placeholder="you@example.com" disabled={Boolean(success)}/></label><label>Phone number<input type="tel" required minLength={7} maxLength={32} autoComplete="tel" value={phone} onChange={e=>setPhone(e.target.value)} placeholder="Your phone number" disabled={Boolean(success)}/></label><label>Password<input type="password" required minLength={10} maxLength={128} autoComplete="new-password" value={password} onChange={e=>setPassword(e.target.value)} placeholder="At least 10 characters" disabled={Boolean(success)}/></label>{error&&<div className="form-error" role="alert">{error}</div>}{success&&<div className="form-success" role="status">{success}<div className="auth-switch"><Link href="/login">Continue to sign in</Link></div></div>}{!success&&<button className="button button-primary full" disabled={busy}>{busy?'Submitting…':'Create DefComm account'}</button>}<div className="auth-switch">Already have a DefComm account? <Link href="/login">Sign in</Link></div></form></main>;
}
