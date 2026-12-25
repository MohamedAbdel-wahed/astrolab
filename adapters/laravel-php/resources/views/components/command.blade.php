{{-- What a command does and the command itself, beside an example of what it brings. --}}
@props(['run', 'title' => null])
<section class="ask">
    <div>
        @if ($title !== null)<h1>{{ $title }}</h1>@endif
        <p>{{ $slot }}</p>
        <div class="run">
            <pre tabindex="0">{{ $run }}</pre>
            {{-- Seen only with the script, which it needs. --}}
            <button type="button" data-copy><x-astrolab::icon name="copy" /><span>Copy</span></button>
        </div>
    </div>
    <div class="sample" aria-hidden="true">
        <b>Example</b>
        <ul>
            @foreach ([['502', 'PHP closed the connection', '/export', '2m'], ['504', 'PHP took too long to answer', '/search', '14m'], ['413', 'The upload was too large', '/photos', '1h'], ['502', 'PHP is not running', '/', '3h']] as [$code, $what, $where, $ago])
                <li><strong>{{ $code }}</strong><span>{{ $what }}<small>{{ $where }}</small></span><time>{{ $ago }}</time></li>
            @endforeach
        </ul>
    </div>
</section>
