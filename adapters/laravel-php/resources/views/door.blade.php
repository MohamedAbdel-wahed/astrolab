@use(Astrolab\Http\Controllers\AssetController)
<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <meta name="robots" content="noindex, nofollow">
    <meta name="color-scheme" content="light dark">
    <title>{{ $password ? 'Sign in' : 'Not open to you yet' }} - Astrolab</title>
    <link rel="stylesheet" href="{{ AssetController::url('style') }}">
    <script src="{{ AssetController::url('script') }}"></script>
</head>
<body>
    <main id="main" class="door">
        <div class="brand">
            <svg viewBox="0 0 24 24" width="32" height="32" aria-hidden="true"><circle cx="12" cy="12" r="9.5"/><circle cx="12" cy="12" r="3.5"/><path d="M12 2.5v6M12 15.5v6M5.3 5.3l4.2 4.2M14.5 14.5l4.2 4.2"/></svg>
            <span>Astrolab<small>{{ config('app.name') }}</small></span>
        </div>
        @if ($password)
            <form class="panel" method="post" action="{{ route('astrolab.sign-in', absolute: false) }}">
                <input type="hidden" name="_token" value="{{ csrf_token() }}">
                <h1>Sign in</h1>
                <label for="password">Password</label>
                <input id="password" name="password" type="password" autocomplete="current-password" required autofocus @if ($error) aria-invalid="true" aria-describedby="error" @endif>
                @if ($error)
                    <p class="wrong" id="error" role="alert">{{ $error }}</p>
                @endif
                <button type="submit">Sign in</button>
            </form>
        @else
            <div class="panel">
                <h1>Not open to you yet</h1>
                <p>Astrolab works, but this site has not said who may see it. If it is yours, choose a password in the application’s folder on the server:</p>
                <pre>php artisan astrolab:password</pre>
                <p>Then open this page again.</p>
            </div>
        @endif
    </main>
</body>
</html>
