<x-astrolab::layout title="Logs">
    <x-astrolab::head title="Logs" :range="$source === null ? null : $range" />

    @if (count($sources) > 1)
        <nav class="tabs" aria-label="Log sources">
            @foreach ($sources as $name)
                <a href="{{ route('astrolab.logs', ['source' => $name, 'range' => $range->key], false) }}" @if ($name === $source) aria-current="page" @endif>{{ \Astrolab\Dashboard\Format::label($name) }}</a>
            @endforeach
        </nav>
    @endif

    @forelse ($panels as $title => $panel)
        <x-astrolab::panel :panel="$panel" :title="$title">
            <x-astrolab::result :data="$panel->data" />
        </x-astrolab::panel>
    @empty
        <section class="panel start">
            <h2>No log sources</h2>
            <p>Add one under sources in config/astrolab.php, then run:</p>
            <pre>php artisan astrolab:install --engine-config</pre>
        </section>
    @endforelse
</x-astrolab::layout>
