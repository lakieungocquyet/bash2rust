#!/bin/bash

NAME="test"

number=$((5 + 2))

name="$NAME"
msg="hello $NAME"
echo $number
echo $name
echo $msg

# hello() {
#     echo hello
#     bwa mem ref.fa r1.fq r2.fq
# }
# bwa mem 
bye() {
    echo bye
}
bye