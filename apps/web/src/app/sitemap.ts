import type { MetadataRoute } from 'next';
export default function sitemap(): MetadataRoute.Sitemap {
  const base = process.env.WEB_PUBLIC_URL ?? process.env.NEXT_PUBLIC_WEB_URL ?? 'http://localhost:3000';
  const root = base.replace(/\/$/, '');
  return [
    { url: root, changeFrequency: 'weekly', priority: 1 },
    { url: `${root}/developers`, changeFrequency: 'weekly', priority: 0.7 },
  ];
}
