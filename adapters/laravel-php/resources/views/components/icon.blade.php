@props(['name'])
{{-- Drawn here so that nothing is loaded from elsewhere. --}}
<svg {{ $attributes->class('icon') }} viewBox="0 0 20 20" width="18" height="18" aria-hidden="true"><path d="{{ [
    'overview' => 'M3 10.5l4-4 3.5 3.5L17 4M3 16h14',
    'reports' => 'M4 16V9M10 16V4M16 16v-5',
    'logs' => 'M3 5h2M8 5h9M3 10h2M8 10h9M3 15h2M8 15h6',
    'health' => 'M2.5 10.5H6l2-5 3.5 9 2-4h4',
    'search' => 'M9 15A6 6 0 109 3a6 6 0 000 12zM13.5 13.5L17 17',
    'close' => 'M5 5l10 10M15 5L5 15',
    'open' => 'M8 4H4v12h12v-4M11 4h5v5M16 4l-7 7',
][$name] }}"/></svg>
