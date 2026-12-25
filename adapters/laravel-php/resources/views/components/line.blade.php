{{-- One line of the list with its mark beside it: a button cannot stand inside a link. --}}
@props(['row', 'grouped' => false])
<li class="line"><x-astrolab::entry :row="$row" :grouped="$grouped" /><x-astrolab::tick :mark="$row['mark']" :which="$row['which']" /></li>
