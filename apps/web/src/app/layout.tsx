import type { Metadata, Viewport } from 'next';
import type { ReactNode } from 'react';
import { Geist, Geist_Mono } from 'next/font/google';
import './globals.css';
import { AuthProvider } from '@/components/AuthProvider';

const geistSans = Geist({ variable: '--font-geist-sans', subsets: ['latin'] });
const geistMono = Geist_Mono({ variable: '--font-geist-mono', subsets: ['latin'] });

export const viewport: Viewport = { themeColor: '#111211', colorScheme: 'dark' };

export const metadata: Metadata = {
  title: { default: 'DefComm Calendar', template: '%s | DefComm Calendar' },
  description: 'Plan events, coordinate teams, share availability and connect meetings with DefComm Calendar.',
  applicationName: 'DefComm Calendar',
  openGraph: { title: 'DefComm Calendar', description: 'A calendar platform for people, teams and developers.', type: 'website' },
};

export default function RootLayout({ children }: Readonly<{ children: ReactNode }>) {
  return <html lang="en"><body className={`${geistSans.variable} ${geistMono.variable}`}><AuthProvider>{children}</AuthProvider></body></html>;
}
