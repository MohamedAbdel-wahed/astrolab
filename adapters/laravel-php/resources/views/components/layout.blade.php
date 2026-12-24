@props(['title', 'live' => false, 'wide' => false])
@use(Astrolab\Http\Controllers\AssetController)
@use(Illuminate\Support\Facades\Route)
@php
    $links = [
        ['Overview', 'astrolab.overview', 'astrolab.overview'],
        ...(Route::has('astrolab.logs') ? [['Logs', 'astrolab.logs', 'astrolab.logs*']] : []),
        ['Reports', 'astrolab.reports.index', 'astrolab.reports.*'],
        ['Health', 'astrolab.health', 'astrolab.health'],
    ];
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
    <header class="top">
        <a class="brand" href="{{ route('astrolab.overview', absolute: false) }}">
            <svg viewBox="0 0 24 24" width="26" height="26" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/><path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>
            <span>Astrolab<small>{{ config('app.name') }}</small></span>
        </a>
        <nav aria-label="Astrolab">
            @foreach ($links as [$label, $route, $active])
                <a href="{{ route($route, absolute: false) }}" @if (request()->routeIs($active)) aria-current="page" @endif>{{ $label }}</a>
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
