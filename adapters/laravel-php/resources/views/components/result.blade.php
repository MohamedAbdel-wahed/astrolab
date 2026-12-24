{{-- What Presenter::present() returns: charts for the shape of the query, then every number. --}}
@props(['data', 'open' => false, 'quiet' => false])
{{-- A panel's slot is rendered even when the panel shows a problem instead. --}}
@if ($data !== [])
@isset ($data['figures'])
    <dl class="figures">
        @foreach ($data['figures'] as $figure)
            <div><dt>{{ $figure['label'] }}</dt><dd>{{ $figure['value'] }}</dd></div>
        @endforeach
    </dl>
@endisset

@foreach ($data['charts'] ?? [] as $chart)
    <figure>
        @if (count($data['charts']) > 1 || $chart['shown'] < $chart['total'])
            <figcaption>
                {{ $chart['title'] }}
                @if ($chart['shown'] < $chart['total'])
                    <small>largest {{ $chart['shown'] }} of {{ $chart['total'] }}, all are in the table</small>
                @endif
            </figcaption>
        @endif
        @isset ($chart['bars'])
            <x-astrolab::bars :bars="$chart['bars']" />
        @else
            <div class="chart" data-chart="{{ json_encode($chart['data'], JSON_THROW_ON_ERROR) }}" role="img" tabindex="0"
                 aria-label="{{ $chart['title'] }} over time. The table has every number."></div>
        @endisset
    </figure>
@endforeach

@foreach ($data['funnels'] ?? [] as $name => $steps)
    <figure>
        @if ($name !== '')
            <figcaption>{{ $name }}</figcaption>
        @endif
        <ol class="funnel">
            @foreach ($steps as $step)
                <li>
                    <span class="name">{{ $step['name'] }}</span>
                    <span class="value">{{ $step['text'] }}</span>
                    <svg class="bar" aria-hidden="true"><rect width="{{ $step['width'] }}%" height="100%" rx="4"/></svg>
                    <span class="aside">
                        @if ($loop->first)
                            started here
                        @else
                            {{ $step['fromPrevious'] }} of the step before, {{ $step['fromStart'] }} of the start
                        @endif
                    </span>
                </li>
            @endforeach
        </ol>
    </figure>
@endforeach

@isset ($data['cohorts'])
    <div class="scroll">
        <table class="cohorts">
            <thead>
                <tr><th scope="col">Started</th><th scope="col" class="number">People</th>
                    @foreach ($data['offsets'] as $offset)
                        <th scope="col" class="cell">Day {{ $offset }}</th>
                    @endforeach
                </tr>
            </thead>
            <tbody>
                @foreach ($data['cohorts'] as $cohort)
                    <tr><th scope="row">{{ $cohort['name'] }}</th><td class="number">{{ $cohort['size'] }}</td>
                        @foreach ($data['offsets'] as $offset)
                            @php($cell = $cohort['cells'][$offset] ?? null)
                            <td class="cell level-{{ $cell['level'] ?? 0 }}" title="{{ $cell['title'] ?? '' }}">{{ $cell['text'] ?? '' }}@if ($cell['open'] ?? false)<span aria-label="not complete yet">*</span>@endif</td>
                        @endforeach
                    </tr>
                @endforeach
            </tbody>
        </table>
    </div>
    <p class="note">* not everyone has reached this day yet.</p>
@endisset

@foreach ($quiet ? [] : $data['notes'] as $note)
    <p class="note">{{ $note }}</p>
@endforeach

<details class="data" @if ($open) open @endif>
    <summary>{{ $quiet ? 'Numbers' : 'Table' }}</summary>
    <div class="scroll" tabindex="0">
        <table>
            <thead><tr>
                @foreach ($data['table']['columns'] as $column)
                    <th scope="col" @class(['number' => $column['number']])>{{ $column['label'] }}</th>
                @endforeach
            </tr></thead>
            <tbody>
                @foreach ($data['table']['rows'] as $row)
                    <tr>
                        @foreach ($row as $i => $cell)
                            <td @class(['number' => $data['table']['columns'][$i]['number']])>@if ($i === 0 && isset($data['table']['links'][$loop->parent->index]))<a href="{{ $data['table']['links'][$loop->parent->index] }}">{{ $cell }}</a>@else{{ $cell }}@endif</td>
                        @endforeach
                    </tr>
                @endforeach
            </tbody>
        </table>
    </div>
    @foreach ($quiet ? $data['notes'] : [] as $note)
        <p class="note">{{ $note }}</p>
    @endforeach
</details>
@endif
