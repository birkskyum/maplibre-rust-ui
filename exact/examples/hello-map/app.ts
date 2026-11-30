import type { Answer, Result, Sources } from './app.contract.d.ts';

export const grants = 'device.geolocation locationPurpose';

const places = [
  { id: 'grossmuenster', name: 'Grossmünster', coordinates: [8.5440, 47.3701] },
  { id: 'fraumuenster', name: 'Fraumünster', coordinates: [8.5414, 47.3697] },
  { id: 'hb', name: 'Zürich HB', coordinates: [8.5402, 47.3779] },
  { id: 'eth', name: 'ETH Zürich', coordinates: [8.5481, 47.3763] },
  { id: 'opera', name: 'Opernhaus', coordinates: [8.5466, 47.3653] },
];

const walk = ['hb', 'eth', 'grossmuenster', 'fraumuenster', 'opera'].map(
  (id) => places.find((place) => place.id === id)!.coordinates,
);

// The map's own sources and layers, in the MapLibre Style Specification's
// terms, the places clustered when zoomed out, Mapterhorn's elevation shaded
// and raised as 3D terrain when `relief` is on, and a location puck where the
// person is. The chosen place is global state, which the pins' expression
// reads. The markers turn the compass with the map, and hold the callout over
// the chosen pin, which is 32 points tall, and the dropped pin.
const content = (
  chosen: string,
  dropped: number[],
  globe: boolean,
  relief: boolean,
  here: number[],
  hereAccuracy: number,
  hereHeading: number,
) => ({
  hitPadding: 8,
  state: { chosen },
  ...(globe ? { projection: { type: 'globe' } } : {}),
  ...(relief ? { terrain: { source: 'relief', exaggeration: 1.5 } } : {}),
  images: {
    pin: { src: 'assets/pin.png', pixelRatio: 2 },
    'pin-selected': { src: 'assets/pin-selected.png', pixelRatio: 2 },
  },
  sources: {
    ...(relief ? { relief: { type: 'raster-dem', url: 'https://tiles.mapterhorn.com/tilejson.json' } } : {}),
    walk: { type: 'geojson', data: { type: 'Feature', properties: {}, geometry: { type: 'LineString', coordinates: walk } } },
    places: {
      type: 'geojson',
      cluster: true,
      clusterRadius: 40,
      clusterMaxZoom: 14,
      data: {
        type: 'FeatureCollection',
        features: places.map(({ id, name, coordinates }) => ({
          type: 'Feature',
          properties: { id, name },
          geometry: { type: 'Point', coordinates },
        })),
      },
    },
  },
  layers: [
    ...(relief
      ? [{ id: 'relief', type: 'hillshade', source: 'relief', beforeType: 'line', paint: { 'hillshade-exaggeration': 0.4 } }]
      : []),
    {
      id: 'walk',
      type: 'line',
      source: 'walk',
      beforeType: 'symbol',
      layout: { 'line-join': 'round', 'line-cap': 'round' },
      paint: { 'line-color': '#1f6feb', 'line-width': 5, 'line-opacity': 0.5 },
    },
    {
      id: 'clusters',
      type: 'circle',
      source: 'places',
      filter: ['has', 'point_count'],
      paint: { 'circle-color': '#1f6feb', 'circle-radius': 16, 'circle-stroke-color': '#ffffff', 'circle-stroke-width': 2 },
    },
    {
      id: 'cluster-count',
      type: 'symbol',
      source: 'places',
      filter: ['has', 'point_count'],
      layout: { 'text-field': ['get', 'point_count_abbreviated'], 'text-font': ['Noto Sans Regular'], 'text-size': 13 },
      paint: { 'text-color': '#ffffff' },
    },
    {
      id: 'places',
      type: 'symbol',
      source: 'places',
      filter: ['!', ['has', 'point_count']],
      layout: {
        'icon-image': ['case', ['==', ['get', 'id'], ['global-state', 'chosen']], 'pin-selected', 'pin'],
        'icon-anchor': 'bottom',
        'icon-allow-overlap': true,
        'text-field': ['get', 'name'],
        'text-font': ['Noto Sans Regular'],
        'text-size': 13,
        'text-anchor': 'top',
        'text-offset': [0, 0.2],
        'text-optional': true,
      },
      paint: { 'text-color': '#1c2024', 'text-halo-color': '#ffffff', 'text-halo-width': 1.5 },
    },
    ...(here.length === 2
      ? [
          {
            id: 'location',
            type: 'org.maplibre.location-puck',
            paint: {
              'puck-position': here,
              'puck-accuracy-radius': hereAccuracy,
              'puck-shadow-radius': 10,
              ...(hereHeading >= 0 ? { 'puck-bearing': hereHeading, 'puck-bearing-visible': true } : {}),
            },
          },
        ]
      : []),
  ],
  markers: {
    compass: { rotationAlignment: 'map' },
    ...Object.fromEntries(
      places
        .filter((place) => place.id === chosen)
        .map((place) => ['callout', { lngLat: place.coordinates, anchor: 'bottom', offset: [0, -36] }]),
    ),
    ...(dropped.length === 2 ? { dropped: { lngLat: dropped, anchor: 'bottom' } } : {}),
  },
});

const fly = (chosen: string) => {
  const place = places.find((p) => p.id === chosen);
  return place ? JSON.stringify({ command: 'flyTo', center: place.coordinates, zoom: 16, duration: 2000 }) : '';
};

const sources: Sources = {
  mapContent: ([chosen, dropped, globe, relief, here, hereAccuracy, hereHeading]): Result<'mapContent'> => ({
    json: JSON.stringify(content(chosen, dropped, globe, relief, here, hereAccuracy, hereHeading)),
    fly: fly(chosen),
  }),
};
export const answer: Answer = (source, args, store, storage, native) =>
  sources[source](args, store, storage, native);
