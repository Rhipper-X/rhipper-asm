# What a C compiler does not write for this processor: a branch to a name in another object, and
# a distance to one as data.
	.set	noreorder
	.text
	.globl	hop
	.ent	hop
hop:
	bal	scale
	nop
	jr	$31
	nop
	.end	hop

	.data
	.globl	distance
distance:
	.word	scale - .
	.word	hop + 8
