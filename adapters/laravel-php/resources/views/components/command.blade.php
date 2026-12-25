{{-- What a command does, then the command, with a button that copies it. --}}
@props(['run'])
<section class="panel ask">
    <span class="sign"><x-astrolab::icon name="logs" /></span>
    <p>{{ $slot }}</p>
    <pre tabindex="0">{{ $run }}</pre>
    {{-- Seen only with the script, which it needs. --}}
    <button type="button" data-copy><x-astrolab::icon name="copy" /><span>Copy command</span></button>
</section>
