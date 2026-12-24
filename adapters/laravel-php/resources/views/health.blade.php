<x-astrolab::layout title="Health">
    <x-astrolab::head title="Health" />

    <p @class(['verdict', 'bad' => $groups['FAIL'] !== []])>
        @if ($groups['FAIL'] !== [])
            {{ count($groups['FAIL']) }} {{ count($groups['FAIL']) === 1 ? 'thing needs' : 'things need' }} fixing.
        @elseif ($groups['WARN'] !== [])
            Everything works. {{ count($groups['WARN']) }} {{ count($groups['WARN']) === 1 ? 'note' : 'notes' }} to read when you have time.
        @else
            Everything works.
        @endif
    </p>

    @foreach (['FAIL' => ['Needs fixing', 'bad', '×'], 'WARN' => ['Good to know', 'warn', '!'], 'PASS' => ['Working', 'good', '✓']] as $status => [$title, $class, $mark])
        @if ($groups[$status] !== [])
            <section class="panel">
                <h2>{{ $title }}</h2>
                <ul class="checks">
                    @foreach ($groups[$status] as $check)
                        <li><span class="mark {{ $class }}" aria-hidden="true">{{ $mark }}</span><span class="what">{{ ucfirst($check->name) }}</span><span class="message">{{ $check->message }}</span></li>
                    @endforeach
                </ul>
            </section>
        @endif
    @endforeach
    <p class="note">The same checks as php artisan astrolab:doctor.</p>
</x-astrolab::layout>
