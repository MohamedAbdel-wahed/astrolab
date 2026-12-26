@props(['title', 'live' => false, 'wide' => false, 'full' => false])
@use(Astrolab\Http\Controllers\AssetController)
@use(Illuminate\Support\Facades\Route)
@use(Astrolab\Dashboard\Logs)
@use(Astrolab\Dashboard\Range)
@php
    // Many applications only want their logs: Reports is in the menu once there is one, or while its page is open.
    $reports = request()->routeIs('astrolab.reports.*') || app(\Astrolab\Reports\ReportRegistry::class)->any();
    $links = [
        ['Overview', 'overview', 'astrolab.overview', 'astrolab.overview'],
        ...($reports ? [['Reports', 'reports', 'astrolab.reports.index', 'astrolab.reports.*']] : []),
        ...(Route::has('astrolab.logs') ? [['Logs', 'logs', 'astrolab.logs', 'astrolab.logs*']] : []),
    ];
    // Each log by its name, when there is more than one to choose from.
    $sources = [];
    if (Route::has('astrolab.logs') && count(app(Logs::class)->sources()) > 1) {
        foreach (app(Logs::class)->sources() as $name) {
            $sources[$name] = app(Logs::class)->label($name);
        }
    }
    // On a server with nginx, the way to add its log stands where the log will.
    $offer = Route::has('astrolab.nginx') && app(Logs::class)->nginxSource() === null && app(\Astrolab\Support\Nginx::class)->isHere();
    if ($offer && $sources === []) {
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
    <link rel="stylesheet" href="{{ AssetController::url('style') }}">
    <script src="{{ AssetController::url('script') }}"></script>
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
                        @if ($offer)
                            <a href="{{ route('astrolab.nginx', absolute: false) }}" @if (request()->routeIs('astrolab.nginx')) aria-current="page" @endif>Nginx errors <small>Add</small></a>
                        @endif
                    </div>
                @endif
            @endforeach
            {{-- For the dashboard's own password: a login of the application is the application's to end. --}}
            @if (request()->hasSession() && app(\Astrolab\Dashboard\Password::class)->signedIn(request()->session()))
                <form class="out" method="post" action="{{ route('astrolab.sign-out', absolute: false) }}">
                    <input type="hidden" name="_token" value="{{ csrf_token() }}">
                    <button type="submit"><x-astrolab::icon name="out" />Sign out</button>
                </form>
            @endif
        </nav>
    </header>
    <main id="main" @class(['wide' => $wide, 'full' => $full]) @if ($live) data-live="10" @endif>
        {{-- Filled by the script, and only when something needs fixing: the checks are too slow to wait for. --}}
        @unless (request()->routeIs('astrolab.health'))
            <div data-health="{{ route('astrolab.health', absolute: false) }}" role="status"></div>
        @endunless
        @if (request()->hasSession() && session('astrolab-trouble'))
            <p class="warning" role="alert">{{ session('astrolab-trouble') }}</p>
        @endif
        {{ $slot }}
    </main>
    @if (request()->hasSession() && Route::has('astrolab.done'))
        {{-- For the buttons that mark a problem as done, wherever they stand on the page. --}}
        <form id="astrolab-done" method="post" action="{{ route('astrolab.done', absolute: false) }}" hidden>
            <input type="hidden" name="_token" value="{{ csrf_token() }}">
            <input type="hidden" name="back" value="{{ request()->getRequestUri() }}">
        </form>
    @endif
</body>
</html>
