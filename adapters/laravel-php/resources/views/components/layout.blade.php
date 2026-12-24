@props(['title', 'live' => false, 'wide' => false])
@use(Astrolab\Http\Controllers\AssetController)
@use(Illuminate\Support\Facades\Route)
@php
    $viewer = Route::has('astrolab.logs') ? app(\Astrolab\Dashboard\Logs::class) : null;
    $logs = $viewer?->sources();
    $links = [
        ['Overview', 'overview', 'astrolab.overview', 'astrolab.overview'],
        ['Reports', 'reports', 'astrolab.reports.index', 'astrolab.reports.*'],
        ...($logs !== null ? [['Logs', 'logs', 'astrolab.logs', 'astrolab.logs*']] : []),
        ['Health', 'health', 'astrolab.health', 'astrolab.health'],
    ];
    $open = request()->routeIs('astrolab.logs*') ? (request()->route('source') ?? $logs[0] ?? null) : null;
@endphp
<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <meta name="robots" content="noindex, nofollow">
    <meta name="color-scheme" content="light dark">
    <title>{{ $title }} - Astrolab</title>
    <link rel="stylesheet" href="{{ AssetController::url('astrolab.css') }}">
    <script src="{{ AssetController::url('astrolab.js') }}"></script>
</head>
<body>
    <a class="skip" href="#main">Skip to content</a>
    <header class="side">
        <a class="brand" href="{{ route('astrolab.overview', absolute: false) }}">
            <svg viewBox="0 0 24 24" width="24" height="24" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/><path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>
            <span>Astrolab<small>{{ config('app.name') }}</small></span>
        </a>
        <nav aria-label="Astrolab">
            @foreach ($links as [$label, $icon, $route, $active])
                <a class="h-{{ $icon }}" href="{{ route($route, absolute: false) }}" @if (request()->routeIs($active)) aria-current="{{ $icon === 'logs' && count($logs) > 1 ? 'true' : 'page' }}" @endif><x-astrolab::icon :name="$icon" />{{ $label }}</a>
                @if ($icon === 'logs' && count($logs) > 1)
                    <div class="sources">
                        @foreach ($logs as $name)
                            <a href="{{ route('astrolab.logs', ['source' => $name], false) }}" @if ($name === $open) aria-current="page" @endif>{{ $viewer->label($name) }}</a>
                        @endforeach
                    </div>
                @endif
            @endforeach
        </nav>
        {{-- Needs the script, which shows it. --}}
        <div class="theme" role="group" aria-label="Colours" data-themes hidden>
            <button type="button" data-theme-is="light">Light</button><button type="button" data-theme-is="dark">Dark</button><button type="button" data-theme-is="" title="As your system">Auto</button>
        </div>
    </header>
    <main id="main" @class(['wide' => $wide]) @if ($live) data-live="10" @endif>
        {{ $slot }}
    </main>
</body>
</html>
