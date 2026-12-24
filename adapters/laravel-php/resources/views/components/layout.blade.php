@props(['title', 'live' => false, 'wide' => false, 'full' => false])
@use(Astrolab\Http\Controllers\AssetController)
@use(Illuminate\Support\Facades\Route)
@use(Astrolab\Dashboard\Logs)
@use(Astrolab\Dashboard\Range)
@php
    $links = [
        ['Overview', 'overview', 'astrolab.overview', 'astrolab.overview'],
        ...(Route::has('astrolab.logs') ? [['Logs', 'logs', 'astrolab.logs', 'astrolab.logs*']] : []),
        ['Reports', 'reports', 'astrolab.reports.index', 'astrolab.reports.*'],
    ];
    // Each log by its name, when there is more than one to choose from.
    $sources = [];
    if (Route::has('astrolab.logs') && count(app(Logs::class)->sources()) > 1) {
        foreach (app(Logs::class)->sources() as $name) {
            $sources[$name] = app(Logs::class)->label($name);
        }
    }
    $inLogs = request()->routeIs('astrolab.logs*');
    $shown = $inLogs ? (request()->route('source') ?? array_key_first($sources)) : null;
    // The time chosen for one log is kept for the next.
    $range = $inLogs && is_string(request()->query('range')) && isset(Range::OPTIONS[request()->query('range')]) ? ['range' => request()->query('range')] : [];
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
    <header class="side" data-side>
        <div class="side-top">
            <a class="brand" href="{{ route('astrolab.overview', absolute: false) }}">
                <svg viewBox="0 0 24 24" width="26" height="26" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/><path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>
                <span>Astrolab<small>{{ config('app.name') }}</small></span>
            </a>
            {{-- Both need the script, which shows them. --}}
            <div class="theme" data-themes hidden>
                <button type="button" class="square" aria-haspopup="menu" aria-expanded="false" aria-controls="themes" aria-label="Colours" title="Colours" data-theme-open><x-astrolab::icon name="sun" /><x-astrolab::icon name="moon" /></button>
                <div class="menu" id="themes" role="menu" aria-label="Colours" hidden>
                    @foreach (['light' => ['Light', 'sun'], 'dark' => ['Dark', 'moon'], '' => ['System', 'system']] as $key => [$label, $icon])
                        <button type="button" role="menuitemradio" aria-checked="false" tabindex="-1" data-theme-is="{{ $key }}"><x-astrolab::icon :name="$icon" />{{ $label }}</button>
                    @endforeach
                </div>
            </div>
            <button type="button" class="square burger" aria-expanded="false" aria-controls="pages" aria-label="Menu" data-menu><x-astrolab::icon name="menu" /></button>
        </div>
        <nav id="pages" aria-label="Astrolab">
            @foreach ($links as [$label, $icon, $route, $active])
                <a href="{{ route($route, absolute: false) }}" @if (request()->routeIs($active) && ! ($icon === 'logs' && $sources !== [])) aria-current="page" @endif><x-astrolab::icon :name="$icon" />{{ $label }}</a>
                @if ($icon === 'logs' && $sources !== [])
                    <div class="under">
                        @foreach ($sources as $name => $title)
                            <a href="{{ route('astrolab.logs', ['source' => $name] + $range, false) }}" @if ($name === $shown) aria-current="page" @endif>{{ $title }}</a>
                        @endforeach
                    </div>
                @endif
            @endforeach
        </nav>
    </header>
    <main id="main" @class(['wide' => $wide, 'full' => $full]) @if ($live) data-live="10" @endif>
        {{-- Filled by the script, and only when something needs fixing: the checks are too slow to wait for. --}}
        @unless (request()->routeIs('astrolab.health'))
            <div data-health="{{ route('astrolab.health', absolute: false) }}" role="status"></div>
        @endunless
        {{ $slot }}
    </main>
</body>
</html>
