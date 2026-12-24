// A Sonarr and a Plex that Seerr knew before fusenet came: two real HTTP servers in Seerr's own
// container, with the shows of a file. They say what Sonarr 4.0.20 and Plex say in the fields that
// Seerr 3.5.2 reads (server/api/servarr/sonarr.ts, server/api/plexapi.ts at its tag).
//
//   node neighbours.mjs SHOWS.json SONARR_PORT PLEX_PORT
//
// SHOWS.json is an array of {id, tvdb, tmdb, title, season, episodes, files, plex}: a show of one
// monitored season with that many episodes and files in Sonarr, and in Plex when `plex` is true.
// Prints `METHOD /path` of each request to Sonarr, and `listening` once both listen.
import { readFileSync } from 'node:fs';
import http from 'node:http';

const [file, sonarrPort, plexPort] = process.argv.slice(2);
const shows = JSON.parse(readFileSync(file, 'utf8'));

const series = (show) => {
  const counts = {
    episodeFileCount: show.files,
    episodeCount: show.episodes,
    totalEpisodeCount: show.episodes,
    sizeOnDisk: show.files * 1000,
    releaseGroups: [],
    percentOfEpisodes: (100 * show.files) / show.episodes,
  };
  return {
    id: show.id,
    title: show.title,
    sortTitle: show.title.toLowerCase(),
    titleSlug: show.title.toLowerCase(),
    status: 'continuing',
    seasons: [{ seasonNumber: show.season, monitored: true, statistics: counts }],
    year: 2015,
    path: `/tv/${show.title}`,
    rootFolderPath: '/tv',
    qualityProfileId: 1,
    seasonFolder: true,
    monitored: true,
    monitorNewItems: 'all',
    tvdbId: show.tvdb,
    seriesType: 'standard',
    genres: [],
    tags: [],
    statistics: { seasonCount: 1, ...counts },
  };
};

const sonarr = (method, path, query, body) => {
  const by = (field, value) => shows.filter((show) => show[field] === Number(value)).map(series);
  const at = `${method} ${path}`;
  if (at === 'GET /system/status') return { appName: 'Sonarr', version: '4.0.20.3014', urlBase: '' };
  if (at === 'GET /qualityProfile') return [{ id: 1, name: 'Any' }];
  if (at === 'GET /rootfolder') return [{ id: 1, path: '/tv', accessible: true, freeSpace: 1, unmappedFolders: [] }];
  if (at === 'GET /tag' || at === 'GET /episode') return [];
  if (at === 'POST /tag') return { id: 1, label: body.label };
  if (at === 'GET /queue') return { page: 1, pageSize: 10, totalRecords: 0, records: [] };
  if (at === 'GET /series') return query.has('tvdbId') ? by('tvdb', query.get('tvdbId')) : shows.map(series);
  if (at === 'GET /series/lookup') return by('tvdb', query.get('term').replace('tvdb:', ''));
  if (at === 'PUT /series') return body;
  if (at === 'POST /command') return { id: 1, name: body.name, status: 'queued' };
  if (method === 'GET' && path.startsWith('/series/')) return by('id', path.slice(8))[0];
};

// A show's rating key is its TMDB id, its season's is that and `-s`.
const plex = (path) => {
  const container = (Metadata) => ({ MediaContainer: { size: Metadata.length, totalSize: Metadata.length, Metadata } });
  const known = shows.filter((show) => show.plex);
  const item = (show) => ({
    ratingKey: `${show.tmdb}`,
    guid: `plex://show/${show.tmdb}`,
    Guid: [{ id: `tmdb://${show.tmdb}` }, { id: `tvdb://${show.tvdb}` }],
    type: 'show',
    title: show.title,
    addedAt: 1700000000,
  });
  const season = (show) => ({ ratingKey: `${show.tmdb}-s`, type: 'season', index: show.season, title: `Season ${show.season}` });
  if (path === '/library/sections') return { MediaContainer: { Directory: [{ key: '1', type: 'show', title: 'Shows', agent: 'tv.plex.agents.series' }] } };
  if (path === '/library/sections/1/all') return container(known.map(item));
  const [, key, children] = path.match(/^\/library\/metadata\/([^/]+)(\/children)?$/) ?? [];
  const show = known.find((each) => key === `${each.tmdb}` || key === `${each.tmdb}-s`);
  if (!show) return undefined;
  if (key.endsWith('-s')) {
    const episode = (_, index) => ({ ratingKey: `${key}${index}`, type: 'episode', index: index + 1, Media: [{ videoResolution: '1080', width: 1920 }] });
    return container(children ? Array.from({ length: show.files }, episode) : [season(show)]);
  }
  return container(children ? [season(show)] : [{ ...item(show), Children: { size: 1, Metadata: [season(show)] } }]);
};

const serve = (port, answer) =>
  new Promise((resolve) => {
    const server = http.createServer(async (request, response) => {
      const url = new URL(request.url, 'http://localhost');
      let text = '';
      for await (const chunk of request) text += chunk;
      const found = answer(request.method, url, text ? JSON.parse(text) : undefined);
      response.writeHead(found === undefined ? 404 : 200, { 'content-type': 'application/json' });
      response.end(JSON.stringify(found ?? { title: 'Not Found', status: 404 }));
    });
    server.listen(Number(port), '127.0.0.1', resolve);
  });

await serve(sonarrPort, (method, url, body) => {
  const path = url.pathname.replace('/api/v3', '');
  console.log(`${method} ${path}`);
  return sonarr(method, path, url.searchParams, body);
});
await serve(plexPort, (_, url) => plex(url.pathname));
console.log('listening');
