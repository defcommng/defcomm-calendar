import type { Metadata } from 'next';
import type { ReactNode } from 'react';
import './globals.css';
import { AuthProvider } from '@/components/AuthProvider';

export const metadata: Metadata = {
  title: { default: 'DefComm Calendar', template: '%s | DefComm Calendar' },
  description: 'Plan events, coordinate teams, share availability and connect meetings with DefComm Calendar.',
  applicationName: 'DefComm Calendar',
  openGraph: { title: 'DefComm Calendar', description: 'A calendar platform for people, teams and developers.', type: 'website' },
};

export default function RootLayout({ children }: Readonly<{ children: ReactNode }>) {
  return <html lang="en"><body><AuthProvider>{children}</AuthProvider></body></html>;
}
