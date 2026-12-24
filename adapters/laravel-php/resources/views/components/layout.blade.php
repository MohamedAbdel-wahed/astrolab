@props(['title', 'live' => false])
@use(Astrolab\Http\Controllers\AssetController)
@use(Illuminate\Support\Facades\Route)
@php
    $links = [
        ['Overview', 'astrolab.overview', 'astrolab.overview'],
        ['Reports', 'astrolab.reports.index', 'astrolab.reports.*'],
        ...(Route::has('astrolab.logs') ? [['Logs', 'astrolab.logs', 'astrolab.logs*']] : []),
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
    <script src="{{ AssetController::url('astrolab.js') }}" defer></script>
</head>
<body>
    <a class="skip" href="#main">Skip to content</a>
    <header class="top">
        <div class="wrap">
            <a class="brand" href="{{ route('astrolab.overview', absolute: false) }}">
                <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/><path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>
                Astrolab
            </a>
            <nav aria-label="Astrolab">
                @foreach ($links as [$label, $route, $active])
                    <a href="{{ route($route, absolute: false) }}" @if (request()->routeIs($active)) aria-current="page" @endif>{{ $label }}</a>
                @endforeach
            </nav>
            <span class="app">{{ config('app.name') }}</span>
        </div>
    </header>
    <main id="main" class="wrap" @if ($live) data-live="10" @endif>
        {{ $slot }}
    </main>
</body>
</html>
