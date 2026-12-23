import type { MetadataRoute } from 'next';
export default function robots(): MetadataRoute.Robots {
  const base = process.env.WEB_PUBLIC_URL ?? process.env.NEXT_PUBLIC_WEB_URL ?? 'http://localhost:3000';
  return { rules: [{ userAgent: '*', allow: ['/', '/developers'], disallow: ['/calendar', '/login', '/register'] }], sitemap: `${base.replace(/\/$/, '')}/sitemap.xml` };
}
