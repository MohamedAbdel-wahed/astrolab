@props(['name'])
{{-- Drawn here so that nothing is loaded from elsewhere. --}}
<svg {{ $attributes->class('icon') }} viewBox="0 0 20 20" width="18" height="18" aria-hidden="true"><path d="{{ [
    'overview' => 'M3 10.5l4-4 3.5 3.5L17 4M3 16h14',
    'reports' => 'M4 16V9M10 16V4M16 16v-5',
    'logs' => 'M3 5h2M8 5h9M3 10h2M8 10h9M3 15h2M8 15h6',
    'search' => 'M9 15A6 6 0 109 3a6 6 0 000 12zM13.5 13.5L17 17',
    'sun' => 'M10 6.5a3.5 3.5 0 100 7 3.5 3.5 0 000-7zM10 2v1.5M10 16.5V18M2 10h1.5M16.5 10H18M4.3 4.3l1.1 1.1M14.6 14.6l1.1 1.1M4.3 15.7l1.1-1.1M14.6 5.4l1.1-1.1',
    'moon' => 'M16.5 11.8A6.8 6.8 0 018.2 3.5a6.8 6.8 0 108.3 8.3z',
    'system' => 'M3 4h14v9H3zM7.5 16.5h5M10 13v3.5',
    'menu' => 'M3 5.5h14M3 10h14M3 14.5h14',
    'done' => 'M10 17.5a7.5 7.5 0 100-15 7.5 7.5 0 000 15zM6.8 10.2l2.2 2.2 4.2-4.6',
    'out' => 'M8 3.5H4v13h4M8.5 10H17M13.5 6.5L17 10l-3.5 3.5',
    'copy' => 'M7.5 7.5h9v9h-9zM12.5 7.5v-4h-9v9h4',
    'close' => 'M5 5l10 10M15 5L5 15',
    'previous' => 'M12 4.5L6.5 10l5.5 5.5',
    'next' => 'M8 4.5l5.5 5.5L8 15.5',
    'open' => 'M8 4H4v12h12v-4M11 4h5v5M16 4l-7 7',
][$name] }}"/></svg>
