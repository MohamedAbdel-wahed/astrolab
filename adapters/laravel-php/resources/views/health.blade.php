<x-astrolab::layout title="Health">
    <x-astrolab::head title="Health" />

    @if ($groups['FAIL'] === [])
        <p class="verdict good">Everything works.{{ $groups['WARN'] === [] ? '' : ' What is below can wait.' }}</p>
    @endif

    @foreach (['FAIL' => ['Fix this', 'bad'], 'WARN' => ['Worth doing', 'warn']] as $status => [$title, $class])
        @if ($groups[$status] !== [])
            <h2>{{ $title }}</h2>
            <ul class="fixes">
                @foreach ($groups[$status] as $problem)
                    <li class="panel {{ $class }}">
                        <h3>{{ $problem->title }}</h3>
                        <p>{{ $problem->why }}</p>
                        @foreach ($problem->steps as [$what, $line])
                            <p class="step">{{ $what }}</p>
                            @if ($line !== null)
                                <pre class="wrapped">{{ $line }}</pre>
                            @endif
                        @endforeach
                    </li>
                @endforeach
            </ul>
        @endif
    @endforeach
    <p class="note">Run commands in your application’s folder. If your configuration is cached, run php artisan config:cache after a change to .env or config/astrolab.php. Every check, also those that pass: php artisan astrolab:doctor.</p>
</x-astrolab::layout>
