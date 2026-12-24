<x-astrolab::layout title="Reports" full>
    <x-astrolab::head title="Reports" :range="$reports->status === 'ok' ? $range : null" />

    @if ($reports->status === 'empty')
        <section class="panel start">
            <h2>No reports yet</h2>
            <p>A report is a question you want answered often, such as new users per day. Create one:</p>
            <pre>php artisan astrolab:make-report NewUsers</pre>
            <p>Then open the new file in app/Reports and choose what it counts.</p>
        </section>
    @else
        <x-astrolab::panel :panel="$reports" class="bare">
            <ul class="reports" data-reports>
                @foreach ($reports->data['reports'] ?? [] as $name => $class)
                    @php($url = route('astrolab.reports.show', ['report' => $name, 'range' => $range->key], false))
                    <li class="panel">
                        <h2><a href="{{ $url }}">{{ \Astrolab\Dashboard\Format::label($name) }}</a><code class="files">{{ $class }}</code></h2>
                        {{-- Filled by the script from the report's own page. --}}
                        <div class="result" data-report-from="{{ $url }}" aria-live="polite"><p class="empty"><a href="{{ $url }}">Open this report</a></p></div>
                    </li>
                @endforeach
            </ul>
            @foreach ($reports->data['skipped'] ?? [] as $skipped)
                <p class="note">Left out: {{ $skipped }}</p>
            @endforeach
            <p class="note" data-reports-note></p>
        </x-astrolab::panel>
    @endif
</x-astrolab::layout>
